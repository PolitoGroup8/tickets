use std::sync::Arc;

use axum::{Json, Router, extract::State, routing::get};
use serde_json::json;
use sqlx::{PgPool, Pool, Postgres, postgres::PgPoolOptions};

use crate::{repository::TicketRepository, service::TicketService, store::PgTickets};

mod auth;
mod config;
mod correlation;
mod db;
mod domain;
mod errors;
mod rabbitmq;
mod repository;
mod service;
mod store;
mod qr;
mod storage;
mod events;
mod tickets;

// psql -h localhost -p 5432 -U user -d TICKETS

pub struct AppState {
    pub auth: auth::Verifier,
    pub pool: Pool<Postgres>,
    pub tickets: TicketService,
}

#[tokio::main]
async fn main() {
    let _ = dotenvy::dotenv();

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let cfg = match config::Config::from_env() {
        Ok(cfg) => cfg,
        Err(msg) => {
            eprintln!("configuration error: {msg}");
            std::process::exit(1);
        }
    };

    let pool = PgPoolOptions::new()
        .max_connections(5)
        .acquire_timeout(std::time::Duration::from_secs(5))
        .connect(&cfg.database_url)
        .await
        .unwrap_or_else(|err| {
            eprintln!("cannot connect to the database: {err}");
            std::process::exit(1);
        });

    if let Err(e) = db::migrator().run(&pool).await {
        eprintln!("the migrations failed: {}", db::migration_failure(&e));
        std::process::exit(1);
    }
    match db::schema_version(&pool).await {
        Ok(version) => tracing::info!("migrations checked, the database is at version {version}"),
        Err(e) => tracing::warn!("cannot read the version of the database: {e}"),
    }

    let repository = Arc::new(PgTickets::new(pool.clone()));
    let consumer_repository = Arc::clone(&repository);
    
    let rabbitmq_connection = rabbitmq::connect().await.unwrap_or_else(|err| {
        eprint!("Cannot connect to RabbitMQ: {err}");
        std::process::exit(1);
    });
    tracing::info!("Connected to RabbitMQ");

    tokio::spawn(rabbitmq::run_consumer(
        rabbitmq_connection,
        consumer_repository,
    ));

    let app = Router::new()
        .route("/health", get(health))
        .layer(axum::middleware::from_fn(correlation::middleware))
        .with_state(app_state(&cfg, pool));

    let addr = std::net::SocketAddr::from(([0, 0, 0, 0], cfg.port));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("bind failed");
    tracing::info!("listening on http://{addr}");
    axum::serve(listener, app).await.expect("server failed");

}

/// The services, built on the adapters of PostgreSQL, and the keys of the issuer of the tokens.
fn app_state(cfg: &config::Config, pool: PgPool) -> Arc<AppState> {
    app_state_with_keys(cfg, pool, Arc::new(auth::Jwks::new(&cfg.issuer)))
}

/// The same, with the keys given: the tests give their own.
fn app_state_with_keys(
    cfg: &config::Config,
    pool: PgPool,
    keys: Arc<dyn auth::KeySource>,
) -> Arc<AppState> {
    // The services receive their ports already built (L15, slide 27): the adapters of
    // store.rs for the repositories, the seat-stream for the changes of the seats, and the
    // clock.
    let tickets: Arc<dyn TicketRepository> = Arc::new(store::PgTickets::new(pool.clone()));
    Arc::new(AppState {      
        pool: pool.clone(),  
        tickets: TicketService::new(tickets),
        auth: auth::Verifier {
            keys,
            issuer: cfg.issuer.clone(),
            audience: cfg.audience.clone(),
        },
    })
}

async fn health(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    match db::db_health(&state.pool).await {
        Ok(()) => Json(json!({ "status": "UP" })),
        Err(_) => Json(json!({ "status": "DOWN" })),
    }
}
