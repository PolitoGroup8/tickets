use async_trait::async_trait;
use sqlx::{PgPool, Postgres, Transaction, prelude::FromRow};
use uuid::Uuid;

use crate::{
    domain::CustomerId,
    repository::{
        Order, OrderLine, ScanDenialReason, ScanRequest, ScanResult, StoreError, TicketRecord,
        TicketRepository, TicketTransaction,
    },
};

impl From<sqlx::Error> for StoreError {
    fn from(e: sqlx::Error) -> StoreError {
        if is_unavailable(&e) {
            StoreError::Unavailable(e.to_string())
        } else {
            StoreError::Failed(e.to_string())
        }
    }
}

/// True when the problem is the database and not the statement, so trying again makes sense.
fn is_unavailable(e: &sqlx::Error) -> bool {
    match e {
        sqlx::Error::Io(_)
        | sqlx::Error::Tls(_)
        | sqlx::Error::Protocol(_)
        | sqlx::Error::PoolTimedOut
        | sqlx::Error::PoolClosed
        | sqlx::Error::WorkerCrashed => true,
        // Classes of PostgreSQL errors: 08 connection, 40 transaction to repeat (deadlock),
        // 53 resources exhausted, 57 shutdown or start in progress
        sqlx::Error::Database(db) => db.code().is_some_and(|code| {
            ["08", "40", "53", "57"]
                .iter()
                .any(|class| code.starts_with(class))
        }),
        _ => false,
    }
}

struct PgTransaction {
    tx: Transaction<'static, Postgres>,
    meta_id: Option<Uuid>,
}

#[derive(FromRow)]
struct TicketRow {
    ticket_id: Uuid,
    meta_id: Uuid,
    sector_id: String,
    sector_name: String,
    seat_id: String,
    seat_label: String,
    seat_row: Option<String>,
    seat_number: Option<i32>,
    issued_at: String,
    status: String,
}

impl From<TicketRow> for TicketRecord {
    fn from(r: TicketRow) -> TicketRecord {
        TicketRecord {
            ticket_id: r.ticket_id.to_string(),
            meta_id: r.meta_id.to_string(),
            sector_id: r.sector_id,
            sector_name: r.sector_name,
            seat_id: r.seat_id,
            seat_label: r.seat_label,
            seat_row: r.seat_row,
            seat_number: r.seat_number,
            issued_at: r.issued_at,
            status: r.status,
        }
    }
}

pub struct PgTickets {
    pool: PgPool,
}

impl PgTickets {
    pub fn new(pool: PgPool) -> PgTickets {
        PgTickets { pool }
    }
}

#[async_trait]
impl TicketRepository for PgTickets {
    async fn begin(&self) -> Result<Box<dyn TicketTransaction>, StoreError> {
        let tx = self.pool.begin().await?;
        Ok(Box::new(PgTransaction { tx, meta_id: None }))
    }

    async fn find_by_order_id(
        &self,
        customer_id: &CustomerId,
        order_id: &str,
        limit: i32,
        cursor: Option<&str>,
    ) -> Result<Vec<TicketRecord>, StoreError> {
        let rows = if let Some(cursor_id) = cursor {
            // Query with cursor: fetch tickets with ID greater than the cursor
            sqlx::query_as::<_, TicketRow>(
                r#"SELECT t.ticket_id, t.meta_id,
                          t.sector_id, t.sector_name, t.seat_id,
                          t.seat_label, t.seat_row, t.seat_number,
                          to_char(t.issued_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"') AS issued_at,
                          t.status
                   FROM ticket t
                   JOIN ticket_meta tm ON tm.ticket_meta_id = t.meta_id
                   WHERE tm.order_id = $1 
                     AND tm.customer_id = $2
                     AND t.ticket_id > $3::UUID
                   ORDER BY t.ticket_id ASC
                   LIMIT $4"#,
            )
            .bind(order_id)
            .bind(customer_id.as_str())
            .bind(cursor_id) // Bind the cursor (UUID string)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?
        } else {
            // Query without cursor: fetch from the beginning
            sqlx::query_as::<_, TicketRow>(
                r#"SELECT t.ticket_id, t.meta_id,
                          t.sector_id, t.sector_name, t.seat_id,
                          t.seat_label, t.seat_row, t.seat_number,
                          to_char(t.issued_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"') AS issued_at,
                          t.status
                   FROM ticket t
                   JOIN ticket_meta tm ON tm.ticket_meta_id = t.meta_id
                   WHERE tm.order_id = $1 
                     AND tm.customer_id = $2
                   ORDER BY t.ticket_id ASC
                   LIMIT $3"#,
            )
            .bind(order_id)
            .bind(customer_id.as_str())
            .bind(limit)
            .fetch_all(&self.pool)
            .await?
        };

        Ok(rows.into_iter().map(TicketRecord::from).collect())
    }

    async fn find_by_ticket_id(
        &self,
        customer_id: &CustomerId,
        ticket_id: &str,
    ) -> Result<Option<TicketRecord>, StoreError> {
        let row = sqlx::query_as::<_, TicketRow>(
            r#"SELECT ticket_id, meta_id,
                      sector_id, sector_name, seat_id,
                      seat_label, seat_row, seat_number,
                      to_char(issued_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"') AS issued_at,
                      status
               FROM ticket t
               JOIN ticket_meta tm ON tm.ticket_meta_id = t.meta_id
               WHERE t.ticket_id = $1::UUID
                 AND tm.customer_id = $2"#,
        )
        .bind(ticket_id)
        .bind(customer_id.as_str())
        .fetch_optional(&self.pool)
        .await?;

        Ok(row.map(TicketRecord::from))
    }

    async fn find_pending_tickets_issued(
        &self,
        order_id: &str,
    ) -> Result<Option<(uuid::Uuid, serde_json::Value)>, StoreError> {
        let event = sqlx::query_as(
            "SELECT o.event_id, o.payload
         FROM ticket_outbox o
         JOIN ticket_meta m ON m.ticket_meta_id = o.meta_id
         WHERE m.order_id = $1 AND o.published_at IS NULL",
        )
        .bind(order_id)
        .fetch_optional(&self.pool)
        .await?;

        Ok(event)
    }

    async fn mark_tickets_issued_published(&self, event_id: uuid::Uuid) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE ticket_outbox SET published_at = now()
         WHERE event_id = $1 AND published_at IS NULL",
        )
        .bind(event_id)
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    async fn scan_ticket(
        &self,
        ticket_id: &str,
        scan_request: &ScanRequest,
        staff_id: &CustomerId,
    ) -> Result<ScanResult, StoreError> {
        todo!("scan_tickets is a stub");
        //Ok(ScanResult::Denied {
        //  reason: ScanDenialReason::InvalidCredential,
        //})
    }
}

#[async_trait]
impl TicketTransaction for PgTransaction {
    async fn save_order(&mut self, order: &Order) -> Result<(), StoreError> {
        let meta_id: Option<Uuid> = sqlx::query_scalar(
            r#"
            INSERT INTO ticket_meta (
                order_id,
                event_id,
                event_title,
                session_id,
                session_starts_at,
                venue_name,
                venue_city,
                customer_id,
                customer_email,
                customer_name
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
            ON CONFLICT (order_id) DO NOTHING
            RETURNING ticket_meta_id
            "#,
        )
        .bind(&order.order_id)
        .bind(&order.event_id)
        .bind(&order.event_title)
        .bind(&order.session_id)
        .bind(order.session_starts_at)
        .bind(&order.venue_name)
        .bind(&order.venue_city)
        .bind(&order.customer_id)
        .bind(&order.customer_email)
        .bind(&order.customer_name)
        .fetch_optional(&mut *self.tx)
        .await?;

        self.meta_id = Some(meta_id.ok_or(StoreError::OrderAlreadyExists)?);

        Ok(())
    }

    async fn save_ticket(
        &mut self,
        order_line: &OrderLine,
        credential_hash: &[u8; 32],
    ) -> Result<String, StoreError> {
        let meta_id = self
            .meta_id
            .ok_or_else(|| StoreError::Failed("Order not saved".into()))?;

        let ticket_id: Uuid = sqlx::query_scalar(
            r#"
        INSERT INTO ticket (
            meta_id,
            sector_id,
            sector_name,
            seat_id,
            seat_label,
            credential_hash
        )
        VALUES ($1, $2, $3, $4, $5, $6)
        RETURNING ticket_id
        "#,
        )
        .bind(meta_id)
        .bind(&order_line.sector_id)
        .bind(&order_line.sector_name)
        .bind(&order_line.seat_id)
        .bind(&order_line.seat_label)
        .bind(credential_hash.as_slice())
        .fetch_one(&mut *self.tx)
        .await?;

        Ok(ticket_id.to_string())
    }

    async fn save_tickets_issued(
        &mut self,
        event_id: Uuid,
        payload: &serde_json::Value,
    ) -> Result<(), StoreError> {
        let meta_id = self
            .meta_id
            .ok_or_else(|| StoreError::Failed("Order not saved".into()))?;

        sqlx::query("INSERT INTO ticket_outbox (event_id, meta_id, payload) VALUES ($1, $2, $3)")
            .bind(event_id)
            .bind(meta_id)
            .bind(payload)
            .execute(&mut *self.tx)
            .await?;

        Ok(())
    }

    async fn commit(self: Box<Self>) -> Result<(), StoreError> {
        self.tx.commit().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    #[tokio::test]
    async fn test_save_and_retrieve_tickets() {
        let pool = PgPool::connect("postgres://user:password@localhost:5432/TICKETS")
            .await
            .unwrap();

        let repository = PgTickets::new(pool);

        let order = Order {
            order_id: "test-order-001".into(),
            customer_id: "customer-001".into(),
            event_id: "event-001".into(),
            event_title: "Test Concert".into(),
            session_id: "session-001".into(),
            session_starts_at: Utc.with_ymd_and_hms(2026, 12, 10, 20, 0, 0).unwrap(),
            venue_name: "Test Arena".into(),
            venue_city: "Milan".into(),
            customer_email: "test@example.com".into(),
            customer_name: Some("Test User".into()),
            lines: vec![OrderLine {
                seat_id: "seat-001".into(),
                seat_label: "A1".into(),
                sector_id: "sector-001".into(),
                sector_name: "VIP".into(),
            }],
        };

        let mut tx: Box<dyn TicketTransaction> = repository.begin().await.unwrap();

        tx.save_order(&order).await.unwrap();

        for line in &order.lines {
            tx.save_ticket(line, &[0_u8; 32]).await.unwrap();
        }

        tx.commit().await.unwrap();

        let customer_id =
            CustomerId::try_from(order.customer_id.clone()).expect("Invalid customer ID");

        let tickets = repository
            .find_by_order_id(&customer_id, &order.order_id, 100, None)
            .await
            .expect("Tickets not found");

        assert_eq!(tickets.len(), 1);
        assert_eq!(tickets[0].seat_label, "A1");

        let ticket = repository
            .find_by_ticket_id(&customer_id, &tickets[0].ticket_id)
            .await
            .unwrap();

        assert!(ticket.is_some());
    }

    #[tokio::test]
    async fn an_unreachable_database_is_temporary_and_a_wrong_statement_is_not() {
        use testcontainers_modules::{
            postgres::Postgres as PostgresImage,
            testcontainers::{ImageExt, runners::AsyncRunner},
        };

        let db = PostgresImage::default()
            .with_tag("17")
            .start()
            .await
            .unwrap();
        let port = db.get_host_port_ipv4(5432).await.unwrap();
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_secs(2))
            .connect(&format!(
                "postgres://postgres:postgres@127.0.0.1:{port}/postgres"
            ))
            .await
            .unwrap();
        let repository = PgTickets::new(pool);

        let customer_id =
            CustomerId::try_from(String::from("customer-xxx")).expect("Invalid customer ID");

        // The migrations did not run: the table does not exist, and trying again is useless
        let missing_table = repository.find_by_order_id(&customer_id, "order-1", 100, None).await.err().unwrap();
        assert!(!missing_table.is_temporary(), "{missing_table}");

        db.stop().await.unwrap();

        let unreachable = repository.find_by_order_id(&customer_id, "order-1", 100, None).await.err().unwrap();
        assert!(unreachable.is_temporary(), "{unreachable}");
    }

    #[tokio::test]
    async fn order_paid_persists_two_tickets() {
        use sha2::{Digest, Sha256};
        use testcontainers_modules::{
            postgres::Postgres as PostgresImage,
            testcontainers::{ImageExt, runners::AsyncRunner},
        };

        let db = PostgresImage::default()
            .with_tag("17")
            .start()
            .await
            .unwrap();
        let host = db.get_host().await.unwrap();
        let port = db.get_host_port_ipv4(5432).await.unwrap();
        let database_url = format!("postgres://postgres:postgres@{host}:{port}/postgres");
        let pool = PgPool::connect(&database_url).await.unwrap();
        crate::db::migrator().run(&pool).await.unwrap();

        let repository = PgTickets::new(pool.clone());

        let payload = br#"{
            "type": "ORDER_PAID",
            "version": 1,
            "data": {
                "orderId": "ordine_test",
                "customerId": "customer_test",
                "customerEmail": "customer@example.test",
                "customerName": "Test User",
                "event": {
                    "eventId": "evt_test",
                    "sessionId": "ses_test",
                    "eventTitle": "Concerto",
                    "startsAt": "2026-12-10T20:00:00Z",
                    "venueName": "Teatro",
                    "venueCity": "Torino"
                },
                "lines": [
                    {"seatId":"seat_14","seatLabel":"E14","sectorId":"s1","sector":"Platea"},
                    {"seatId":"seat_15","seatLabel":"E15","sectorId":"s1","sector":"Platea"}
                ]
            }
        }"#;

        let customer_id =
            CustomerId::try_from(String::from("customer_test")).expect("Invalid customer ID");

        let failed = crate::service::issue_tickets_from_message(
            payload,
            "corr-1",
            &repository,
            |_, _| async { Err(StoreError::Failed("QR upload failed".into())) },
        )
        .await;

        assert!(failed.is_err());
        assert!(
            repository
                .find_by_order_id(&customer_id, "ordine_test", 100, None)
                .await
                .unwrap()
                .is_empty()
        );

        let uploaded = std::sync::Mutex::new(Vec::new());
        let (_, generated) = crate::service::issue_tickets_from_message(
            payload,
            "corr-1",
            &repository,
            |ticket_id, token| {
                uploaded
                    .lock()
                    .unwrap()
                    .push((ticket_id, Sha256::digest(token.as_bytes())));
                std::future::ready(Ok(()))
            },
        )
        .await
        .unwrap();

        assert_eq!(generated.len(), 2);
        let uploaded = uploaded.into_inner().unwrap();
        assert_eq!(uploaded.len(), generated.len());

        for (ticket_id, expected_hash) in uploaded {
            let ticket_id = Uuid::parse_str(&ticket_id).unwrap();
            let stored_hash: Vec<u8> =
                sqlx::query_scalar("SELECT credential_hash FROM ticket WHERE ticket_id = $1")
                    .bind(ticket_id)
                    .fetch_one(&pool)
                    .await
                    .unwrap();

            assert_eq!(stored_hash.as_slice(), &expected_hash[..]);
        }

        

        let persisted = repository
            .find_by_order_id(&customer_id, "ordine_test", 100, None)
            .await
            .expect("OrderPaid must persist tickets");

        assert_eq!(persisted.len(), 2);
        assert_eq!(persisted[0].meta_id, persisted[1].meta_id);
        assert!(persisted.iter().all(|ticket| ticket.status == "UNSCANNED"));

        let (_, replayed) = crate::service::issue_tickets_from_message(
            payload,
            "corr-1",
            &repository,
            |_, _| async {
                panic!("a redelivered order must reuse its existing QR codes");
            },
        )
        .await
        .expect("a redelivered order must return its existing tickets");

        assert_eq!(replayed.len(), generated.len());
        for original in &generated {
            assert!(
                replayed
                    .iter()
                    .any(|issued| issued.ticket_id == original.ticket_id)
            );
        }

        let (event_id, queued) = repository
            .find_pending_tickets_issued("ordine_test")
            .await
            .unwrap()
            .expect("TicketsIssued must be pending");

        // Event envelope
        assert_eq!(queued["eventId"], event_id.to_string());
        assert_eq!(queued["correlationId"], "corr-1");
        assert_eq!(queued["type"], "TICKETS_ISSUED");
        assert_eq!(queued["version"], 1);
        assert_eq!(queued["producer"], "tickets");

        // Customer information
        assert_eq!(queued["data"]["orderId"], "ordine_test");
        assert_eq!(queued["data"]["customerEmail"], "customer@example.test");
        assert_eq!(queued["data"]["customerName"], "Test User");

        // Event metadata
        assert_eq!(queued["data"]["event"]["eventTitle"], "Concerto");
        assert_eq!(queued["data"]["event"]["startsAt"], "2026-12-10T20:00:00Z");
        assert_eq!(queued["data"]["event"]["venueName"], "Teatro");
        assert_eq!(queued["data"]["event"]["venueCity"], "Torino");

        // Ticket information
        let queued_tickets = queued["data"]["tickets"]
            .as_array()
            .expect("tickets must be an array");

        assert_eq!(queued_tickets.len(), 2);

        for (seat_label, sector) in [("E14", "Platea"), ("E15", "Platea")] {
            assert!(
                queued_tickets.iter().any(|ticket| {
                    ticket["seatLabel"] == seat_label
                        && ticket["sector"] == sector
                        && ticket["ticketId"].is_string()
                        && ticket["qrObjectKey"].is_string()
                }),
                "Missing ticket with seat {seat_label} and sector {sector}"
            );
        }

        repository
            .mark_tickets_issued_published(event_id)
            .await
            .unwrap();

        assert!(
            repository
                .find_pending_tickets_issued("ordine_test")
                .await
                .unwrap()
                .is_none()
        );
    }
}
