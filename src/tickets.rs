use std::sync::Arc;
use axum::{Json, extract::{Path, Query, State}};
use crate::{AppState, auth::{Customer, GateStaff}, domain::{EventInfo, TicketStatus}, errors::AppError};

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
    pub order_id: Option<String>,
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


// | `GET /api/v1/tickets`                  | `Customer`  | `customer` |
// | `GET /api/v1/tickets/{ticketId}`       | `Customer`  | `customer` |
// | `POST /api/v1/tickets/{ticketId}/scans`| `GateStaff` | `staff`    |
// --- Handlers ---

/// GET /api/v1/tickets
pub async fn get_customer_tickets(
    State(app): State<Arc<AppState>>,
    Customer(caller): Customer,
    Query(params): Query<ListTicketsQuery>,
) -> Result<Json<TicketsResponse>, AppError> {
    // 1. Validate limit (min 1, max 100)
    let limit = params.limit.unwrap_or(20);
    if limit > 100 {
        return Err(AppError::Invalid("limit must be between 1 and 100".into()));
    }

    // 2. Call service/repository to fetch tickets
    // let tickets = app.repository.list_tickets(&caller.subject, params.order_id, limit, params.cursor).await?;
    
    // 3. Map to response struct
    // let response = TicketsResponse { ... };
    
    // TODO: Implement actual logic
    Ok(Json(TicketsResponse {
        items: vec![],
        next_cursor: None,
        limit,
    }))
}
/// GET /api/v1/tickets/{ticketId}
pub async fn get_ticket_details(
    State(app): State<Arc<AppState>>,
    Customer(caller): Customer,
    Path(ticket_id): Path<String>, // Pattern match to extract the value directly
) -> Result<Json<TicketDetailsResponse>, AppError> {
    
    // ticket_id is now a String directly

    // TODO: Implement actual logic
    Ok(Json(TicketDetailsResponse {
        ticket_id: ticket_id.clone(), // Clone if you need to pass it to another function later
        order_id: String::new(),
        event_id: String::new(),
        session_id: String::new(),
        seat_id: String::new(),
        seat_label: String::new(),
        sector_id: String::new(),
        sector: String::new(),
        event: EventInfo { event_title: String::new(), starts_at: String::new(), venue_name: String::new() },
        status: TicketStatus::Unscanned,
        issued_at: String::new(),
        scanned_at: None,
        credential: None,
    }))
}

/// POST /api/v1/tickets/{ticketId}/scans
pub async fn scan_ticket(
    State(app): State<Arc<AppState>>,
    GateStaff(caller): GateStaff,
    Path(ticket_id): Path<String>, // Pattern match to extract the value directly
    Json(scan_req): Json<ScanRequest>,
) -> Result<Json<ScanResultResponse>, AppError> {
    
    // ticket_id is now a String directly

    // TODO: Implement actual logic
    Ok(Json(ScanResultResponse {
        scan_id: scan_req.scan_id,
        ticket_id: ticket_id.clone(),
        session_id: scan_req.session_id,
        result: "ADMITTED".to_string(),
        admitted_at: chrono::Utc::now().to_rfc3339(),
        gate: scan_req.gate,
        replayed: false,
    }))
}