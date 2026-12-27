//! The correlation id: one code that follows a purchase through the logs of every service.
//!
//! It arrives with `ORDER_PAID` (field `correlationId`) or with an HTTP request (header
//! `X-Correlation-Id`), it is shown in every log line written meanwhile, and it leaves with
//! `TICKETS_ISSUED`. It is only for reading the logs: duplicates are recognised by `orderId`.

use axum::{
    extract::Request,
    http::{HeaderName, HeaderValue},
    middleware::Next,
    response::Response,
};
use serde::Deserialize;
use tracing::{Instrument, Span};
use uuid::Uuid;

pub(crate) const HEADER: HeaderName = HeaderName::from_static("x-correlation-id");

const MAX_LENGTH: usize = 100;

/// The received id, or a new one when it is missing or not valid. The id comes from outside and
/// ends in the logs, so only letters, digits, `.`, `_` and `-` are accepted: a line break, for
/// example, could write a false log line.
pub(crate) fn or_new(received: Option<&str>) -> String {
    match received {
        Some(id) if is_valid(id) => id.to_string(),
        _ => Uuid::new_v4().to_string(),
    }
}

fn is_valid(id: &str) -> bool {
    (1..=MAX_LENGTH).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// The id of a RabbitMQ message. It is read apart from the order, so that a message that cannot
/// be processed still has its id in the log, and a wrong id never discards a paid order.
pub(crate) fn from_message(body: &[u8]) -> String {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Envelope {
        correlation_id: Option<serde_json::Value>,
    }

    let envelope = serde_json::from_slice::<Envelope>(body).ok();
    let received = envelope.and_then(|envelope| envelope.correlation_id);
    or_new(received.as_ref().and_then(|id| id.as_str()))
}

/// The span that puts the id in the log lines. Its level is `error` because a span below the
/// level of `RUST_LOG` is dropped: with `RUST_LOG=warn` the errors would lose their id.
pub(crate) fn span(correlation_id: &str) -> Span {
    tracing::error_span!("correlation", id = %correlation_id)
}

/// Reads or creates the id of an HTTP request, and sends it back in the response.
pub(crate) async fn middleware(mut request: Request, next: Next) -> Response {
    let received = request.headers().get(&HEADER).and_then(|id| id.to_str().ok());
    let id = or_new(received);
    let header = HeaderValue::from_str(&id).expect("a valid id has only ASCII characters");

    request.headers_mut().insert(HEADER, header.clone());
    let mut response = next.run(request).instrument(span(&id)).await;
    response.headers_mut().insert(HEADER, header);
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, body::Body, routing::get};
    use tower::ServiceExt;

    #[test]
    fn keeps_a_valid_id() {
        assert_eq!(or_new(Some("acquisto-1_a.B")), "acquisto-1_a.B");
        assert_eq!(or_new(Some(&"a".repeat(100))), "a".repeat(100));
    }

    #[test]
    fn replaces_a_missing_or_invalid_id() {
        let too_long = "a".repeat(101);
        for received in [None, Some(""), Some("a b"), Some("a\nb"), Some("è"), Some(too_long.as_str())] {
            let id = or_new(received);
            assert!(Uuid::parse_str(&id).is_ok(), "{received:?} became {id}");
        }
    }

    #[test]
    fn reads_the_id_of_a_message() {
        // Also when the rest of the message is not an order
        assert_eq!(from_message(br#"{"correlationId":"corr-1","type":"OTHER"}"#), "corr-1");

        for body in [&b"{}"[..], b"not json", br#"{"correlationId":12}"#, br#"{"correlationId":null}"#] {
            assert!(Uuid::parse_str(&from_message(body)).is_ok());
        }
    }

    async fn header_of_response(received: Option<&str>) -> String {
        let app = Router::new()
            .route("/health", get(|| async { "UP" }))
            .layer(axum::middleware::from_fn(middleware));

        let mut request = Request::builder().uri("/health");
        if let Some(id) = received {
            request = request.header(HEADER, id);
        }
        let response = app.oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
        response.headers()[HEADER].to_str().unwrap().to_string()
    }

    #[tokio::test]
    async fn http_response_returns_the_id() {
        assert_eq!(header_of_response(Some("corr-http-1")).await, "corr-http-1");
        assert!(Uuid::parse_str(&header_of_response(None).await).is_ok());
    }
}
