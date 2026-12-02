use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct ResetCardsSnapshot {
    pub cards: Vec<ResetCard>,
    pub error: Option<String>,
}

impl From<Result<Vec<ResetCard>, String>> for ResetCardsSnapshot {
    fn from(result: Result<Vec<ResetCard>, String>) -> Self {
        match result {
            Ok(cards) => Self { cards, error: None },
            Err(error) => Self {
                cards: Vec::new(),
                error: Some(error),
            },
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ResetCard {
    pub id: String,
    pub label: String,
    pub expires_at_ms: Option<u64>,
    #[serde(skip)]
    pub granted_at_ms: Option<u64>,
}

pub fn parse_expiry_ms(value: &Value) -> Option<u64> {
    let timestamp = match value {
        Value::Number(number) => number.as_u64()?,
        Value::String(value) => {
            let value = value.trim();
            if let Ok(timestamp) = value.parse::<u64>() {
                timestamp
            } else {
                let date = OffsetDateTime::parse(value, &Rfc3339).ok()?;
                return u64::try_from(date.unix_timestamp_nanos() / 1_000_000)
                    .ok()
                    .filter(|&timestamp| timestamp > 0);
            }
        }
        _ => return None,
    };
    match timestamp {
        0 => None,
        1..1_000_000_000_000 => Some(timestamp * 1000),
        1_000_000_000_000..=253_402_300_799_999 => Some(timestamp),
        _ => None,
    }
}
