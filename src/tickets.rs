use crate::{
    AppState,
    auth::{Customer, GateStaff},
    domain::{CustomerId, EventInfo, TicketStatus},
    errors::AppError,
};
use axum::{
    Json,
    extract::{Path, Query, State},
};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TicketsResponse {
    pub items: Vec<TicketDetailsResponse>,
    pub next_cursor: Option<String>,
    pub limit: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TicketDetailsResponse {
    pub ticket_id: String,
    pub order_id: String,
    pub event_id: String,
    pub session_id: String,
    pub seat_id: String,
    pub seat_label: String,
    pub sector_id: String,
    pub sector: String,
    pub event: EventInfo,
    pub status: TicketStatus,
    pub issued_at: String,
    pub scanned_at: Option<String>,
    // Option<String> handles both the "WithCredential" (Some) and "Without" (None) cases
    pub credential: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanResultResponse {
    pub scan_id: String,
    pub ticket_id: String,
    pub session_id: String,
    pub result: String, // Always "ADMITTED"
    pub admitted_at: String,
    pub gate: String,
    pub replayed: bool,
}

// --- Query Parameters ---

#[derive(Debug, Deserialize)]
pub struct ListTicketsQuery {
    pub order_id: String,
    pub limit: Option<u32>,
    pub cursor: Option<String>,
}

// --- Scan Request Body ---

#[derive(Debug, Deserialize)]
pub struct ScanRequest {
    pub scan_id: String,
    pub session_id: String,
    pub credential: String,
    pub gate: String,
}

// | `GET /api/v1/tickets`                  | `Customer`  | `CUSTOMER`       |
// | `GET /api/v1/tickets/{ticketId}`       | `Customer`  | `CUSTOMER`       |
// | `POST /api/v1/tickets/{ticketId}/scans`| `GateStaff` | `GATE_STAFF`     |
// --- Handlers ---

/// GET /api/v1/tickets
pub async fn get_customer_tickets(
    State(app): State<Arc<AppState>>,
    Customer(caller): Customer,
    Query(params): Query<ListTicketsQuery>,
) -> Result<Json<TicketsResponse>, AppError> {
    // 1. Validate limit (min 1, max 100)

    let customer = CustomerId::try_from(caller.subject).map_err(AppError::Forbidden)?;

    let limit = params.limit.unwrap_or(100);
    let cursor = params.cursor.as_deref(); 

    if !(1..=100).contains(&limit) {
        return Err(AppError::Invalid("limit must be between 1 and 100".into()));
    }

    let records = app
        .tickets
        .repository
        .find_by_order_id(&customer, &params.order_id, limit as i32, cursor)
        .await?;

    unimplemented!("full implementation for milestone 5")

}
/// GET /api/v1/tickets/{ticketId}
pub async fn get_ticket_details(
    State(app): State<Arc<AppState>>,
    Customer(caller): Customer,
    Path(ticket_id): Path<String>, // Pattern match to extract the value directly
) -> Result<Json<TicketDetailsResponse>, AppError> {
    let customer = CustomerId::try_from(caller.subject).map_err(AppError::Forbidden)?;

    unimplemented!("full implementation for milestone 5")
}

/// POST /api/v1/tickets/{ticketId}/scans
pub async fn scan_ticket(
    State(app): State<Arc<AppState>>,
    GateStaff(caller): GateStaff,
    Path(ticket_id): Path<String>, // Pattern match to extract the value directly
    Json(scan_req): Json<ScanRequest>,
) -> Result<Json<ScanResultResponse>, AppError> {
    
    unimplemented!("full implementation for milestone 5")

}
