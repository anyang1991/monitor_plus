use crate::reset_cards::parse_expiry_ms;
use serde::Serialize;
use serde_json::Value;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const FEED_URL: &str = "https://codex-reset.com/api/feed";
const DAY_MS: u64 = 86_400_000;

#[derive(Clone, Serialize, Default, Debug)]
pub struct TiboSnapshot {
    pub ok: bool,
    pub error: Option<String>,
    pub next_date: Option<String>,
    pub next_date_full: Option<String>,
    pub effective_at_ms: Option<u64>,
    pub summary: Option<String>,
    pub url: Option<String>,
    pub announced_at: Option<String>,
    pub confidence: Option<String>,
    pub preview_note: Option<String>,
    pub signal_summary: Option<String>,
    pub stale: bool,
    pub fetched_at_ms: u64,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn utc_date(ms: u64) -> String {
    let unix_seconds = (ms / 1000) as i64;
    time::OffsetDateTime::from_unix_timestamp(unix_seconds)
        .map(|date| date.date().to_string())
        .unwrap_or_default()
}

fn summary(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)?
        .as_str()
        .map(|text| text.chars().take(160).collect())
}

fn recent(ts: u64, now: u64) -> bool {
    ts <= now && now - ts <= 2 * DAY_MS
}

fn next_reset(events: &[Value], now: u64) -> Option<(&Value, Option<u64>, Option<String>)> {
    let resets = || {
        events.iter().filter(|event| {
            event["type"].as_str() == Some("reset") && event["preview"].as_bool() != Some(true)
        })
    };

    if let Some((event, time)) = resets()
        .filter_map(|event| Some((event, parse_expiry_ms(&event["effective_at"])?)))
        .filter(|&(_, time)| time >= now)
        .min_by_key(|&(_, time)| time)
    {
        return Some((event, Some(time), Some(utc_date(time))));
    }

    let today = utc_date(now);
    if let Some((event, day)) = resets()
        // 旧版 feed 没有 time_kind，其 date 是日期；它也不提供具体时间。
        .filter(|event| event["time_kind"].is_null() && event["effective_at"].is_null())
        .filter_map(|event| Some((event, event["date"].as_str()?)))
        .filter(|&(_, day)| day >= today.as_str())
        .min_by_key(|&(_, day)| day)
    {
        return Some((event, None, Some(day.into())));
    }

    resets()
        .filter(|event| event["effective_at"].is_null())
        .filter_map(|event| Some((event, parse_expiry_ms(&event["announced_at"])?)))
        .filter(|&(_, timestamp)| recent(timestamp, now))
        .max_by_key(|&(_, timestamp)| timestamp)
        .map(|(event, _)| (event, None, None))
}

fn parse_feed(body: &Value, now: u64) -> TiboSnapshot {
    let Some(events) = body["events"].as_array() else {
        return TiboSnapshot {
            error: Some("官宣数据缺少事件列表".into()),
            fetched_at_ms: now,
            ..Default::default()
        };
    };

    let mut snapshot = TiboSnapshot {
        ok: true,
        stale: body["stale"].as_bool().unwrap_or(false),
        signal_summary: summary(&body["signal"], "summary"),
        fetched_at_ms: now,
        ..Default::default()
    };

    if let Some((event, effective_at_ms, date)) = next_reset(events, now) {
        snapshot.next_date = date
            .as_deref()
            .and_then(|date| date.get(5..))
            .map(str::to_owned);
        snapshot.next_date_full = date;
        snapshot.effective_at_ms = effective_at_ms;
        snapshot.summary = summary(event, "summary");
        snapshot.url = event["url"].as_str().map(str::to_owned);
        snapshot.announced_at = event["announced_at"].as_str().map(str::to_owned);
        snapshot.confidence = event["confidence"].as_str().map(str::to_owned);
    } else {
        let preview_event = events
            .iter()
            .filter(|event| {
                event["type"].as_str() == Some("reset") && event["preview"].as_bool() == Some(true)
            })
            .filter_map(|event| Some((event, parse_expiry_ms(&event["announced_at"])?)))
            .filter(|&(_, ts)| recent(ts, now))
            .max_by_key(|&(_, ts)| ts)
            .map(|(event, _)| (event, "summary"));
        let preview_tweet = || {
            const HINTS: &[&str] = &[
                "will be resets",
                "resets tomorrow",
                "reset tomorrow",
                "resets today",
                "reset today",
            ];
            body["tweets"]
                .as_array()?
                .iter()
                .filter(|tweet| {
                    tweet["tibo_lane"].as_str() == Some("reset_related")
                        && tweet["explicit_reset_claim"].as_bool() != Some(true)
                        && tweet["text"].as_str().is_some_and(|text| {
                            let text = text.to_ascii_lowercase();
                            HINTS.iter().any(|hint| text.contains(hint))
                        })
                })
                .filter_map(|tweet| Some((tweet, parse_expiry_ms(&tweet["at"])?)))
                .filter(|&(_, ts)| recent(ts, now))
                .max_by_key(|&(_, ts)| ts)
                .map(|(tweet, _)| (tweet, "text"))
        };
        if let Some((record, key)) = preview_event.or_else(preview_tweet) {
            snapshot.preview_note = Some("Tibo 预告近期将重置".into());
            snapshot.summary = summary(record, key);
            snapshot.url = record["url"].as_str().map(str::to_owned);
            snapshot.confidence = Some("preview".into());
        }
    }

    snapshot
}

pub async fn poll_once(client: &reqwest::Client) -> TiboSnapshot {
    let result = async {
        let response = client
            .get(FEED_URL)
            .header("Accept", "application/json")
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .map_err(|error| format!("请求失败: {error}"))?;
        if !response.status().is_success() {
            return Err(format!("HTTP {}", response.status()));
        }
        response
            .json::<Value>()
            .await
            .map_err(|error| format!("解析失败: {error}"))
    }
    .await;
    let now = now_ms();
    match result {
        Ok(body) => parse_feed(&body, now),
        Err(error) => TiboSnapshot {
            error: Some(error),
            fetched_at_ms: now,
            ..Default::default()
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: u64 = 1_796_126_400_000; // 2026-12-01 12:00 UTC

    #[test]
    fn published_date_does_not_create_a_countdown() {
        let feed = json!({"events": [
            {"type":"credits","date":"2026-12-01","effective_at":"2026-12-01T14:00:00Z"},
            {"type":"reset","date":"2026-12-01","announced_at":"2026-12-01T06:13:50Z",
             "time_kind":"announcement / confirmation time","summary":"Global reset tomorrow around 4pm PST"}
        ]});
        let snapshot = parse_feed(&feed, NOW);
        assert!(snapshot.ok);
        assert_eq!(snapshot.effective_at_ms, None);
        assert_eq!(snapshot.next_date_full, None);
        assert_eq!(
            snapshot.summary.as_deref(),
            Some("Global reset tomorrow around 4pm PST")
        );
    }

    #[test]
    fn picks_nearest_explicit_upcoming_time_even_if_it_was_announced_earlier() {
        let feed = json!({"events": [
            {"type":"reset","date":"2026-11-25","effective_at":"2026-12-02T10:00:00Z"},
            {"type":"reset","date":"2026-11-24","effective_at":"2026-12-01T15:00:00Z","summary":"nearest"},
            {"type":"reset","date":"2026-12-01","effective_at":"2026-12-01T11:00:00Z"}
        ]});
        let snapshot = parse_feed(&feed, NOW);
        assert_eq!(
            snapshot.effective_at_ms,
            parse_expiry_ms(&json!("2026-12-01T15:00:00Z"))
        );
        assert_eq!(snapshot.summary.as_deref(), Some("nearest"));
    }

    #[test]
    fn older_feed_dates_are_displayed_without_an_invented_time() {
        let feed = json!({"events": [
            {"type":"reset","date":"2026-12-03"},
            {"type":"reset","date":"2026-11-25"},
            {"type":"reset","date":"2026-12-02"}
        ]});
        let snapshot = parse_feed(&feed, NOW);
        assert_eq!(snapshot.next_date_full.as_deref(), Some("2026-12-02"));
        assert_eq!(snapshot.effective_at_ms, None);
    }

    #[test]
    fn previews_ignore_old_posts_and_banked_only_posts() {
        let feed = json!({"events": [], "tweets": [
            {"tibo_lane":"reset_related","at":"2026-11-25T10:30:00Z","text":"reset tomorrow"},
            {"tibo_lane":"reset_related","at":"2026-12-01T10:30:00Z","text":"The banked credits are here"}
        ]});
        assert!(parse_feed(&feed, NOW).preview_note.is_none());
        let today = json!({"events":[],"tweets":[
            {"tibo_lane":"reset_related","at":"2026-12-01T10:30:00Z","text":"resets tomorrow"}
        ]});
        assert!(parse_feed(&today, NOW).preview_note.is_some());
    }

    #[test]
    fn malformed_feed_is_reported_as_an_error() {
        assert!(!parse_feed(&json!({"events": null}), NOW).ok);
    }
}
