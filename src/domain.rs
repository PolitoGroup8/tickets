use std::str::FromStr;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::repository::StoreError;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventInfo {
    pub event_title: String,
    pub starts_at: String, // DateTime formatted as ISO 8601 string
    pub venue_name: String,
}


#[derive(Debug, PartialEq, Eq, Serialize, Deserialize, Clone)]
pub enum TicketStatus {
    #[serde(rename = "not_scanned")]
    Unscanned,
    #[serde(rename = "scanned")]
    Scanned,
    #[serde(rename = "revoked")]
    Revoked,
}
impl FromStr for TicketStatus {
    type Err = StoreError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "UNSCANNED" => Ok(Self::Unscanned),
            "SCANNED" => Ok(Self::Scanned),
            "REVOKED" => Ok(Self::Revoked),
            other => Err(StoreError::Failed(format!(
                "Unknown ticket status: {other}"
            ))),
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "type")]
pub enum OrderMessage {
    #[serde(rename = "ORDER_PAID")]
    OrderPaid { data: PaidOrder },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaidOrder {
    pub(crate) order_id: String,
    pub(crate) customer_id: String,
    pub(crate) customer_email: String,
    pub(crate) customer_name: Option<String>,
    pub(crate) event: EventSnapshot,
    pub(crate) lines: Vec<PaidOrderLine>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaidOrderLine {
    pub(crate) seat_id: String,
    pub(crate) seat_label: String,
    pub(crate) sector_id: String,
    #[serde(rename = "sector")]
    // nel json riceviamo sector ma per leggibilità del codice mettiamo sector_name
    pub(crate) sector_name: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct NewTicket {
    pub(crate) ticket_id: String,
    pub(crate) seat_id: String,
    pub(crate) seat_label: String,
    pub(crate) sector_id: String,
    pub(crate) sector_name: String,
    pub(crate) status: TicketStatus,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EventSnapshot {
    pub(crate) event_id: String,
    pub(crate) session_id: String,
    pub(crate) event_title: String,
    pub(crate) starts_at: DateTime<Utc>,
    pub(crate) venue_name: String,
    pub(crate) venue_city: String,
}

pub struct CustomerId(String);

impl CustomerId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for CustomerId {
    type Error = String;

    fn try_from(subject: String) -> Result<CustomerId, String> {
        if subject.trim().is_empty() {
            return Err("must not be blank".to_string());
        }
        if subject.chars().count() > 255 {
            return Err("must have at most 255 characters".to_string());
        }
        Ok(CustomerId(subject))
    }
}
