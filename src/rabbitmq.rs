use std::{future::Future, sync::Arc, time::Duration};

use lapin::{Connection, ConnectionProperties, ExchangeKind, uri::AMQPUri};
use lapin::{
    message::Delivery,
    options::{
        BasicAckOptions, BasicConsumeOptions, BasicRejectOptions, ExchangeDeclareOptions,
        QueueBindOptions, QueueDeclareOptions,
    },
    types::FieldTable,
};
use tokio_stream::StreamExt;
use tracing::Instrument;
use uuid::Uuid;

use crate::repository::{StoreError, TicketRepository};
use crate::store::PgTickets;

/// Attesa prima di riprovare, dopo un errore temporaneo o una connessione persa.
const RETRY_DELAY: Duration = Duration::from_secs(5);

pub(crate) async fn connect() -> Result<Connection, Box<dyn std::error::Error + Send + Sync>> {
    let mut uri = AMQPUri::default();

    uri.authority.host = std::env::var("RABBITMQ_HOST")?;
    uri.authority.port = std::env::var("RABBITMQ_PORT")?.parse()?;
    uri.authority.userinfo.username = std::env::var("RABBITMQ_DEFAULT_USER")?;
    uri.authority.userinfo.password = std::env::var("RABBITMQ_DEFAULT_PASS")?;

    Ok(Connection::connect_uri(uri, ConnectionProperties::default()).await?)
}

pub(crate) async fn publish_tickets_issued(
    channel: &lapin::Channel,
    event: &serde_json::Value,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    use lapin::{BasicProperties, Confirmation, options::BasicPublishOptions};

    let payload = serde_json::to_vec(event)?;
    let confirmation = channel
        .basic_publish(
            "tickets-events".into(),
            "tickets.issued".into(),
            BasicPublishOptions {
                mandatory: true,
                ..Default::default()
            },
            &payload,
            BasicProperties::default()
                .with_content_type("application/json".into())
                .with_delivery_mode(2),
        )
        .await?
        .await?;

    match confirmation {
        Confirmation::Ack(None) => Ok(()),
        Confirmation::Ack(Some(_)) => Err("TICKETS_ISSUED was not routed to a queue".into()),
        _ => Err("RabbitMQ did not confirm TICKETS_ISSUED".into()),
    }
}

async fn publish_pending_tickets_issued(
    channel: &lapin::Channel,
    repository: &PgTickets,
    order_id: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if let Some((event_id, payload)) = repository.find_pending_tickets_issued(order_id).await? {
        publish_tickets_issued(channel, &payload).await?;
        repository.mark_tickets_issued_published(event_id).await?;
        tracing::info!("TICKETS_ISSUED published: eventId={event_id}, orderId={order_id}");
    }

    Ok(())
}

/// Consuma gli ordini finché il servizio è acceso. Se RabbitMQ, RustFS o il database non
/// rispondono, aspetta e riparte con una connessione nuova: i messaggi senza ack tornano in coda.
pub(crate) async fn run_consumer(mut connection: Connection, repository: Arc<PgTickets>) {
    loop {
        match consume_queue_message(&connection, Arc::clone(&repository)).await {
            Ok(()) => tracing::warn!("RabbitMQ consumer stopped: the queue was closed"),
            Err(err) => tracing::error!("RabbitMQ consumer stopped: {err}"),
        }

        // Se la connessione è già caduta la chiusura fallisce, e va bene così
        let _ = connection.close(200, "consumer restart".into()).await;
        connection = reconnect().await;
    }
}

async fn reconnect() -> Connection {
    loop {
        tracing::info!("RabbitMQ consumer restarts in {} s", RETRY_DELAY.as_secs());
        tokio::time::sleep(RETRY_DELAY).await;

        match connect().await {
            Ok(connection) => return connection,
            Err(err) => tracing::error!("cannot connect to RabbitMQ: {err}"),
        }
    }
}

async fn consume_queue_message(
    connection: &Connection,
    repository: Arc<PgTickets>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let storage_client = crate::storage::client_from_env()?;
    let storage_bucket = std::env::var("RUSTFS_BUCKET")?;

    let client = &storage_client;
    let bucket = storage_bucket.as_str();

    let upload_qr = move |ticket_id: String, token| async move {
        let png = crate::qr::generate_ticket_qr_png(&ticket_id, token)
            .map_err(|err| StoreError::QrUploadFailed(err.to_string()))?;

        crate::storage::upload_ticket_qr(client, bucket, &ticket_id, png)
            .await
            .map_err(|err| StoreError::QrUploadFailed(err.to_string()))?;

        Ok(())
    };

    let queue = "tickets.order-paid";
    let channel = connection.create_channel().await?;

    channel
        .queue_declare(
            queue.into(),
            QueueDeclareOptions::durable(),
            FieldTable::default(),
        )
        .await?;

    // Exchange + coda di Notifications + binding (idempotente)
    channel
        .exchange_declare(
            "tickets-events".into(),
            ExchangeKind::Direct,
            ExchangeDeclareOptions {
                durable: true,
                ..Default::default()
            },
            FieldTable::default(),
        )
        .await?;
    channel
        .queue_declare(
            "notifications.ticket-issued".into(),
            QueueDeclareOptions::durable(),
            FieldTable::default(),
        )
        .await?;
    channel
        .queue_bind(
            "notifications.ticket-issued".into(),
            "tickets-events".into(),
            "tickets.issued".into(),
            QueueBindOptions::default(),
            FieldTable::default(),
        )
        .await?;

    let publisher = connection.create_channel().await?;
    publisher
        .confirm_select(lapin::options::ConfirmSelectOptions::default())
        .await?;

    let mut consumer = channel
        .basic_consume(
            queue.into(),
            "tickets_service".into(),
            BasicConsumeOptions::default(),
            FieldTable::default(),
        )
        .await?;

    tracing::info!("Listening on {queue}");

    while let Some(delivery) = consumer.next().await {
        let delivery = delivery?;

        // Da qui ogni riga di log di questo messaggio mostra il suo correlation ID
        let correlation_id = crate::correlation::from_message(&delivery.data);
        let span = crate::correlation::span(&correlation_id);

        handle_order_paid(&delivery, &correlation_id, &publisher, &repository, &upload_qr)
            .instrument(span)
            .await?;
    }

    Ok(())
}

async fn handle_order_paid<Fut>(
    delivery: &Delivery,
    correlation_id: &str,
    publisher: &lapin::Channel,
    repository: &PgTickets,
    upload_qr: impl Fn(String, Uuid) -> Fut,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>>
where
    Fut: Future<Output = Result<(), StoreError>>,
{
    // STORAGE NEL DB

    match crate::service::issue_tickets_from_message(
        &delivery.data,
        correlation_id,
        repository,
        upload_qr,
    )
    .await
    {
        Ok((order_id, tickets)) => {
            tracing::info!("ORDER_PAID handled: orderId={order_id}, {} ticket(s)", tickets.len());
            tracing::debug!("{tickets:#?}");

            // I TICKET GENERATI LI RIMANDIAMO SULLA CODA
            if let Err(err) = publish_pending_tickets_issued(publisher, repository, &order_id).await
            {
                tracing::error!("cannot publish TICKETS_ISSUED: orderId={order_id}, {err}");
                delivery
                    .reject(BasicRejectOptions { requeue: true })
                    .await?;
                return Err(err);
            }

            delivery.ack(BasicAckOptions::default()).await?;
        }
        Err(err) => {
            tracing::error!("cannot process the order message: {err}");

            // Un errore temporaneo rimette l'ordine in coda e fa ripartire il consumer dopo
            // l'attesa. Gli altri fallirebbero sempre, quindi il messaggio viene scartato.
            let requeue = err
                .downcast_ref::<StoreError>()
                .is_some_and(StoreError::is_temporary);

            delivery.reject(BasicRejectOptions { requeue }).await?;

            if requeue {
                return Err(err);
            }
        }
    }

    Ok(())
}
