use crate::reset_cards::parse_expiry_ms;
use serde::Serialize;
use serde_json::Value;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const FEED_URL: &str = "https://codex-reset.com/api/feed";
const FORECAST_URL: &str = "https://codex-reset.com/api/forecast";
const DAY_MS: u64 = 86_400_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AnnouncementKind {
    QuotaReset,
    BankedCard,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AnnouncementConfirmation {
    Account,
    Source,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct ObservedAnnouncement {
    pub kind: AnnouncementKind,
    pub at_ms: u64,
}

#[derive(Clone, Serialize, Default, Debug)]
pub struct TiboSnapshot {
    pub ok: bool,
    pub error: Option<String>,
    pub next_date: Option<String>,
    pub next_date_full: Option<String>,
    pub effective_at_ms: Option<u64>,
    pub deadline_at_ms: Option<u64>,
    pub window_expired: bool,
    pub event_kind: Option<AnnouncementKind>,
    pub confirmation: Option<AnnouncementConfirmation>,
    pub confirmed_at_ms: Option<u64>,
    pub last_observed: Option<ObservedAnnouncement>,
    pub summary: Option<String>,
    pub url: Option<String>,
    pub announced_at: Option<String>,
    pub confidence: Option<String>,
    pub preview_note: Option<String>,
    pub signal_summary: Option<String>,
    pub stale: bool,
    pub fetched_at_ms: u64,
    #[serde(skip)]
    pub event_id: Option<String>,
    #[serde(skip)]
    pub(crate) announced_at_ms: Option<u64>,
    #[serde(skip)]
    pub evidence_start_ms: Option<u64>,
    #[serde(skip)]
    pub(crate) previous_quota_reset_at_ms: Option<u64>,
    #[serde(skip)]
    pub(crate) source_fetched_at_ms: Option<u64>,
    #[serde(skip)]
    pub(crate) forecast_updates_window: bool,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn utc_date(ms: u64) -> String {
    time::OffsetDateTime::from_unix_timestamp((ms / 1000) as i64)
        .map(|date| date.date().to_string())
        .unwrap_or_default()
}

fn summary(value: &Value, key: &str) -> Option<String> {
    value[key]
        .as_str()
        .map(|text| text.chars().take(160).collect())
}

fn recent(ts: u64, now: u64) -> bool {
    ts <= now && now - ts <= 2 * DAY_MS
}

#[derive(Clone, Copy)]
struct Event<'a> {
    data: &'a Value,
    kind: AnnouncementKind,
    id: Option<&'a str>,
    announced: Option<u64>,
    effective: Option<u64>,
    observed: Option<u64>,
    legacy_date: Option<&'a str>,
}

impl<'a> Event<'a> {
    fn new(data: &'a Value) -> Option<Self> {
        if data["preview"].as_bool() == Some(true) {
            return None;
        }
        let kind = match (
            data["type"].as_str(),
            data["reset_kind"].as_str(),
            data["kind"].as_str(),
        ) {
            (Some("credits" | "reset"), Some("banked"), _) | (_, _, Some("banked")) => {
                AnnouncementKind::BankedCard
            }
            (Some("reset"), _, _) => AnnouncementKind::QuotaReset,
            _ => return None,
        };
        let announced =
            parse_expiry_ms(&data["announced_at"]).or_else(|| parse_expiry_ms(&data["at"]));
        let effective = parse_expiry_ms(&data["effective_at"]);
        let completed = match kind {
            AnnouncementKind::QuotaReset => {
                data["observation_result"].as_str() == Some("reset_observed")
            }
            AnnouncementKind::BankedCard => data["banked_state"].as_str() == Some("available"),
        };
        let observed = completed
            .then(|| {
                parse_expiry_ms(&data["observed_at"])
                    .or(effective)
                    .or(announced)
            })
            .flatten();
        let legacy_date = if data["time_kind"].is_null() && data["effective_at"].is_null() {
            data["date"].as_str()
        } else {
            None
        };
        Some(Self {
            data,
            kind,
            id: data["id"].as_str(),
            announced,
            effective,
            observed,
            legacy_date,
        })
    }

    fn timestamp(self) -> u64 {
        self.observed
            .or(self.announced)
            .or(self.effective)
            .unwrap_or(0)
    }
}

fn deadline(window: &Value) -> Option<u64> {
    // A window end is a deadline. An approximate target cannot be treated as an effective time.
    parse_expiry_ms(&window["end_at"]).or_else(|| {
        (window["target_kind"].as_str() == Some("deadline"))
            .then(|| parse_expiry_ms(&window["target_at"]))
            .flatten()
    })
}

fn parse_feed(body: &Value, forecast: &Value, now: u64) -> TiboSnapshot {
    let Some(rows) = body["events"].as_array() else {
        return TiboSnapshot {
            error: Some("官宣数据缺少事件列表".into()),
            fetched_at_ms: now,
            ..Default::default()
        };
    };
    let events: Vec<_> = rows
        .iter()
        .chain(body["banked_observations"].as_array().into_iter().flatten())
        .filter_map(Event::new)
        .collect();

    let signal = &body["signal"];
    let official = &forecast["official_signal"];
    let alert = &forecast["latest_alert"];
    let matches_forecast =
        |event: Event<'_>| event.id.is_some() && official["tweet_id"].as_str() == event.id;
    let event_deadline = |event: Event<'_>| {
        deadline(&event.data["official_window"]).or_else(|| {
            matches_forecast(event)
                .then(|| deadline(&official["window"]))
                .flatten()
        })
    };
    let explicitly_expired = |event: Event<'_>| {
        event.id.is_some()
            && alert["id"].as_str() == event.id
            && alert["state"].as_str() == Some("expired")
    };
    let window_ended = |event: Event<'_>| {
        explicitly_expired(event) || event_deadline(event).is_some_and(|at| at <= now)
    };
    let active_id = signal["tweet_id"]
        .as_str()
        .filter(|_| signal["active"].as_bool() == Some(true))
        .filter(|_| parse_expiry_ms(&signal["at"]).is_some_and(|at| recent(at, now)));
    let active = active_id.and_then(|id| {
        events
            .iter()
            .copied()
            .filter(|event| event.id == Some(id))
            .max_by_key(|event| event.observed.is_some())
    });
    let upcoming = events
        .iter()
        .copied()
        .filter(|&event| {
            event.observed.is_none()
                && event.effective.is_some_and(|time| time >= now)
                && !window_ended(event)
        })
        .min_by_key(|event| event.effective);
    let today = utc_date(now);
    let dated = events
        .iter()
        .copied()
        .filter(|&event| {
            event.observed.is_none()
                && event.legacy_date.is_some_and(|day| day >= today.as_str())
                && !window_ended(event)
        })
        .min_by_key(|event| event.legacy_date);
    let latest = events
        .iter()
        .copied()
        .filter(|event| {
            recent(event.timestamp(), now)
                && (event.kind == AnnouncementKind::QuotaReset
                    || event.observed.is_some()
                    || matches!(
                        event.data["banked_state"].as_str(),
                        Some("announced" | "arriving")
                    ))
        })
        .max_by_key(|event| event.timestamp());

    let mut snapshot = TiboSnapshot {
        ok: true,
        stale: body["stale"].as_bool().unwrap_or(false),
        signal_summary: summary(signal, "summary"),
        source_fetched_at_ms: parse_expiry_ms(&body["fetched_at"]),
        fetched_at_ms: now,
        ..Default::default()
    };
    // The feed can retain an active marker after that round is complete or its window ends.
    let pending_signal = active.filter(|event| event.observed.is_none());
    let open_signal = pending_signal
        .filter(|&event| !window_ended(event))
        .or_else(|| {
            let id = official["tweet_id"].as_str()?;
            if alert["state"].as_str() != Some("active")
                || alert["id"].as_str() != Some(id)
                || !parse_expiry_ms(&official["at"]).is_some_and(|at| recent(at, now))
            {
                return None;
            }
            events.iter().copied().find(|&event| {
                event.id == Some(id) && event.observed.is_none() && !window_ended(event)
            })
        });
    let Some(event) = open_signal
        .or(upcoming)
        .or(dated)
        .or(pending_signal)
        .or(latest)
        .or(active)
    else {
        apply_preview(&mut snapshot, rows, body, now);
        return snapshot;
    };

    let matching_forecast = matches_forecast(event);
    snapshot.window_expired = explicitly_expired(event);
    snapshot.forecast_updates_window = matching_forecast || snapshot.window_expired;
    let observed = event.observed.filter(|&time| time <= now);

    let previous_in_kind = events
        .iter()
        .filter(|previous| previous.kind == event.kind && previous.id != event.id)
        .filter_map(|previous| previous.observed)
        .filter(|&at| at <= now && event.announced.is_some_and(|announced| at >= announced))
        .max();
    let evidence_start = event
        .effective
        .or_else(|| {
            matching_forecast
                .then(|| parse_expiry_ms(&official["window"]["start_at"]))
                .flatten()
        })
        .or(event.announced);
    snapshot.evidence_start_ms = evidence_start.map(|start| {
        previous_in_kind.map_or(start, |previous| start.max(previous.saturating_add(1)))
    });

    snapshot.last_observed = events
        .iter()
        .filter(|previous| previous.id != event.id)
        .filter_map(|previous| {
            let at = previous.observed?;
            recent(at, now).then_some(ObservedAnnouncement {
                kind: previous.kind,
                at_ms: at,
            })
        })
        .max_by_key(|previous| previous.at_ms);
    snapshot.previous_quota_reset_at_ms = events
        .iter()
        .filter(|previous| previous.id != event.id && previous.kind == AnnouncementKind::QuotaReset)
        .filter_map(|previous| previous.observed)
        .filter(|&at| at <= now)
        .max();
    snapshot.event_id = event.id.map(str::to_owned);
    snapshot.announced_at_ms = event.announced;
    snapshot.event_kind = Some(event.kind);
    snapshot.effective_at_ms = event.effective;
    snapshot.deadline_at_ms = event_deadline(event);
    snapshot.confirmation = observed.map(|_| AnnouncementConfirmation::Source);
    snapshot.confirmed_at_ms = observed;
    snapshot.next_date_full = event
        .effective
        .map(utc_date)
        .or_else(|| event.legacy_date.map(str::to_owned));
    snapshot.next_date = snapshot
        .next_date_full
        .as_deref()
        .and_then(|date| date.get(5..))
        .map(str::to_owned);
    snapshot.summary = summary(event.data, "summary").or_else(|| summary(event.data, "text"));
    snapshot.url = event.data["url"].as_str().map(str::to_owned);
    snapshot.announced_at = event.data["announced_at"]
        .as_str()
        .or_else(|| event.data["at"].as_str())
        .map(str::to_owned);
    snapshot.confidence = event.data["confidence"].as_str().map(str::to_owned);
    snapshot
}

fn apply_preview(snapshot: &mut TiboSnapshot, events: &[Value], body: &Value, now: u64) {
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

pub fn reconcile(previous: &mut Option<TiboSnapshot>, mut next: TiboSnapshot) -> TiboSnapshot {
    if let Some(old) = previous.as_ref() {
        let replay = next
            .source_fetched_at_ms
            .zip(old.source_fetched_at_ms)
            .is_some_and(|(next, old)| next < old);
        if (!next.ok || replay)
            && next.fetched_at_ms.saturating_sub(old.fetched_at_ms) <= 15 * 60_000
        {
            return TiboSnapshot {
                stale: true,
                fetched_at_ms: next.fetched_at_ms,
                ..old.clone()
            };
        }
        if replay {
            return TiboSnapshot {
                error: Some("官宣源返回旧快照".into()),
                fetched_at_ms: next.fetched_at_ms,
                ..Default::default()
            };
        }
        if next.event_id.is_some() && next.event_id == old.event_id {
            if !next.forecast_updates_window
                && next.effective_at_ms.is_none()
                && next.deadline_at_ms.is_none()
            {
                next.deadline_at_ms = old.deadline_at_ms;
                next.window_expired = old.window_expired;
            }
            if next.confirmation.is_none()
                && old.confirmation == Some(AnnouncementConfirmation::Source)
            {
                next.confirmation = old.confirmation;
                next.confirmed_at_ms = old.confirmed_at_ms;
            }
        }
    }
    if next.ok {
        *previous = Some(next.clone());
    }
    next
}

async fn get_json(client: &reqwest::Client, url: &str, timeout: Duration) -> Result<Value, String> {
    let response = client
        .get(url)
        .header("Accept", "application/json")
        .timeout(timeout)
        .send()
        .await
        .map_err(|error| format!("请求失败: {error}"))?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status()));
    }
    response
        .json()
        .await
        .map_err(|error| format!("解析失败: {error}"))
}

pub async fn poll_once(client: &reqwest::Client) -> TiboSnapshot {
    let (feed, forecast) = tokio::join!(
        get_json(client, FEED_URL, Duration::from_secs(15)),
        get_json(client, FORECAST_URL, Duration::from_secs(5)),
    );
    let now = now_ms();
    match feed {
        Ok(body) => parse_feed(&body, &forecast.unwrap_or_default(), now),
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
        let snapshot = parse_feed(&feed, &Value::Null, NOW);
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
        let snapshot = parse_feed(&feed, &Value::Null, NOW);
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
        let snapshot = parse_feed(&feed, &Value::Null, NOW);
        assert_eq!(snapshot.next_date_full.as_deref(), Some("2026-12-02"));
        assert_eq!(snapshot.effective_at_ms, None);
    }

    #[test]
    fn previews_ignore_old_posts_and_banked_only_posts() {
        let feed = json!({"events": [], "tweets": [
            {"tibo_lane":"reset_related","at":"2026-11-25T10:30:00Z","text":"reset tomorrow"},
            {"tibo_lane":"reset_related","at":"2026-12-01T10:30:00Z","text":"The banked credits are here"}
        ]});
        assert!(parse_feed(&feed, &Value::Null, NOW).preview_note.is_none());
        let today = json!({"events":[],"tweets":[
            {"tibo_lane":"reset_related","at":"2026-12-01T10:30:00Z","text":"resets tomorrow"}
        ]});
        assert!(parse_feed(&today, &Value::Null, NOW).preview_note.is_some());
    }

    #[test]
    fn active_followup_is_distinct_from_the_previous_confirmed_reset() {
        let feed = json!({
            "signal": {"active": true, "tweet_id": "next", "at": "2026-12-01T04:44:12Z"},
            "events": [
                {"id":"previous","type":"reset","time_kind":"announcement / confirmation time",
                 "announced_at":"2026-12-01T04:46:02Z","observed_at":"2026-12-01T04:46:02Z",
                 "observation_result":"reset_observed","reset_verification_status":"pending"},
                {"id":"next","type":"reset","time_kind":"announcement / confirmation time",
                 "announced_at":"2026-12-01T04:44:12Z","summary":"All done; tomorrow we reset again."}
            ]
        });
        let forecast = json!({"official_signal": {"tweet_id":"next","window":{
            "start_at":"2026-12-01T04:44:12Z","end_at":"2026-12-02T07:59:59.999Z","target_kind":"deadline"
        }}});
        let snapshot = parse_feed(&feed, &forecast, NOW);
        let previous = parse_expiry_ms(&json!("2026-12-01T04:46:02Z")).unwrap();
        assert_eq!(snapshot.event_id.as_deref(), Some("next"));
        assert_eq!(snapshot.confirmation, None);
        assert_eq!(snapshot.last_observed.unwrap().at_ms, previous);
        assert_eq!(snapshot.evidence_start_ms, Some(previous + 1));
        assert_eq!(
            snapshot.deadline_at_ms,
            parse_expiry_ms(&json!("2026-12-02T07:59:59.999Z"))
        );
        assert_eq!(snapshot.effective_at_ms, None);
        assert_eq!(
            parse_feed(
                &feed,
                &json!({"official_signal": {
                    "tweet_id":"wrong","window":{"end_at":"2026-12-02T07:59:59.999Z"}
                }}),
                NOW
            )
            .deadline_at_ms,
            None
        );
    }

    #[test]
    fn reset_observed_is_done_even_when_other_verification_field_is_pending() {
        let feed = json!({"events": [
            {"id":"reset","type":"reset","announced_at":"2026-12-01T08:00:00Z",
             "observation_result":"reset_observed","reset_verification_status":"pending"}
        ]});
        let snapshot = parse_feed(&feed, &Value::Null, NOW);
        assert_eq!(snapshot.event_kind, Some(AnnouncementKind::QuotaReset));
        assert_eq!(
            snapshot.confirmation,
            Some(AnnouncementConfirmation::Source)
        );
        assert_eq!(
            snapshot.confirmed_at_ms,
            parse_expiry_ms(&json!("2026-12-01T08:00:00Z"))
        );
    }

    #[test]
    fn unrelated_banked_observation_does_not_confirm_a_separate_announcement() {
        let feed = json!({"signal":{"active":true,"tweet_id":"announced","at":"2026-12-01T08:00:00Z"},
            "events":[{"id":"announced","type":"credits","reset_kind":"banked","banked_state":"announced",
             "announced_at":"2026-12-01T08:00:00Z","separate_grant":true}],
            "banked_observations":[{"id":"landed","kind":"banked","banked_state":"available",
             "at":"2026-12-01T09:00:00Z","after_announcement":true}]});
        let snapshot = parse_feed(&feed, &Value::Null, NOW);
        assert_eq!(snapshot.event_kind, Some(AnnouncementKind::BankedCard));
        assert_eq!(snapshot.confirmation, None);
        assert_eq!(
            snapshot.last_observed.unwrap().kind,
            AnnouncementKind::BankedCard
        );
        let observed = parse_feed(
            &json!({"events":[],"banked_observations":feed["banked_observations"]}),
            &Value::Null,
            NOW,
        );
        assert_eq!(observed.event_kind, Some(AnnouncementKind::BankedCard));
        assert_eq!(
            observed.confirmation,
            Some(AnnouncementConfirmation::Source)
        );
    }

    #[test]
    fn temporary_source_failure_does_not_replace_a_confirmed_event() {
        let mut previous = Some(TiboSnapshot {
            ok: true,
            confirmation: Some(AnnouncementConfirmation::Source),
            confirmed_at_ms: Some(NOW - 1),
            event_id: Some("event".into()),
            source_fetched_at_ms: Some(NOW),
            fetched_at_ms: NOW,
            ..Default::default()
        });
        let result = reconcile(
            &mut previous,
            TiboSnapshot {
                error: Some("offline".into()),
                fetched_at_ms: NOW + 1000,
                ..Default::default()
            },
        );
        assert!(result.stale);
        assert_eq!(result.confirmation, Some(AnnouncementConfirmation::Source));

        let replay = reconcile(
            &mut previous,
            TiboSnapshot {
                ok: true,
                source_fetched_at_ms: Some(NOW - 1),
                fetched_at_ms: NOW + 2000,
                ..Default::default()
            },
        );
        assert_eq!(replay.event_id.as_deref(), Some("event"));
        assert_eq!(replay.confirmation, Some(AnnouncementConfirmation::Source));

        let next = reconcile(
            &mut previous,
            TiboSnapshot {
                ok: true,
                event_id: Some("next".into()),
                source_fetched_at_ms: Some(NOW + 1),
                fetched_at_ms: NOW + 3000,
                ..Default::default()
            },
        );
        assert_eq!(next.confirmation, None);
    }

    #[test]
    fn keeps_the_same_deadline_during_a_forecast_outage_but_allows_a_correction() {
        let feed = json!({
            "signal":{"active":true,"tweet_id":"active","at":"2026-12-01T10:00:00Z"},
            "events":[{"id":"active","type":"reset","time_kind":"announcement / confirmation time",
              "announced_at":"2026-12-01T10:00:00Z"}]
        });
        let known = json!({"official_signal":{"tweet_id":"active","window":{
            "end_at":"2026-12-02T07:59:59Z","target_kind":"deadline"
        }}});
        let mut previous = Some(parse_feed(&feed, &known, NOW));
        let expected = parse_expiry_ms(&json!("2026-12-02T07:59:59Z"));
        let missing = reconcile(&mut previous, parse_feed(&feed, &Value::Null, NOW + 60_000));
        assert_eq!(missing.deadline_at_ms, expected);
        let corrected = json!({"official_signal":{"tweet_id":"active","window":null}});
        let updated = reconcile(&mut previous, parse_feed(&feed, &corrected, NOW + 120_000));
        assert_eq!(updated.deadline_at_ms, None);
    }

    #[test]
    fn a_completed_signal_does_not_hide_the_next_scheduled_reset() {
        let feed = json!({
            "signal":{"active":true,"tweet_id":"finished","at":"2026-12-01T10:00:00Z"},
            "events":[
                {"id":"finished","type":"reset","observed_at":"2026-12-01T11:40:00Z",
                 "announced_at":"2026-12-01T10:00:00Z","observation_result":"reset_observed"},
                {"id":"next","type":"reset","announced_at":"2026-12-01T11:00:00Z",
                 "effective_at":"2026-12-02T16:00:00Z"}
            ]
        });
        let view = parse_feed(&feed, &Value::Null, NOW);
        assert_eq!(view.event_id.as_deref(), Some("next"));
        assert_eq!(view.confirmation, None);
        assert_eq!(
            view.last_observed.unwrap().at_ms,
            parse_expiry_ms(&json!("2026-12-01T11:40:00Z")).unwrap()
        );
    }

    #[test]
    fn current_forecast_surfaces_a_known_followup_when_feed_marker_is_already_complete() {
        let feed = json!({
            "signal":{"active":true,"tweet_id":"finished","at":"2026-12-01T10:00:00Z"},
            "events":[
                {"id":"finished","type":"reset","observed_at":"2026-12-01T11:40:00Z",
                 "announced_at":"2026-12-01T10:00:00Z","observation_result":"reset_observed"},
                {"id":"next","type":"reset","announced_at":"2026-12-01T11:00:00Z"}
            ]
        });
        let forecast = json!({
            "latest_alert":{"id":"next","state":"active"},
            "official_signal":{"tweet_id":"next","at":"2026-12-01T11:00:00Z",
             "window":{"end_at":"2026-12-02T07:59:59Z","target_kind":"deadline"}}
        });
        let view = parse_feed(&feed, &forecast, NOW);
        assert_eq!(view.event_id.as_deref(), Some("next"));
        assert_eq!(view.confirmation, None);
        assert!(view.deadline_at_ms.is_some());
        assert!(view.last_observed.is_some());
    }

    #[test]
    fn an_expired_window_yields_to_the_next_scheduled_reset() {
        let feed = json!({
            "signal":{"active":true,"tweet_id":"expired","at":"2026-12-01T08:00:00Z"},
            "events":[
                {"id":"expired","type":"reset","announced_at":"2026-12-01T08:00:00Z",
                 "official_window":{"end_at":"2026-12-01T11:00:00Z"}},
                {"id":"next","type":"reset","announced_at":"2026-12-01T10:00:00Z",
                 "effective_at":"2026-12-02T16:00:00Z"}
            ]
        });
        let view = parse_feed(&feed, &Value::Null, NOW);
        assert_eq!(view.event_id.as_deref(), Some("next"));
        assert!(!view.window_expired);
    }

    #[test]
    fn explicit_expiry_replaces_the_old_window_and_still_allows_late_confirmation() {
        let mut feed = json!({
            "signal":{"active":true,"tweet_id":"current","at":"2026-12-01T08:00:00Z"},
            "events":[{"id":"current","type":"reset","announced_at":"2026-12-01T08:00:00Z"}]
        });
        let known = json!({"official_signal":{"tweet_id":"current","window":{
            "end_at":"2026-12-01T13:00:00Z"
        }}});
        let mut previous = Some(parse_feed(&feed, &known, NOW));
        let expired = json!({"latest_alert":{"id":"current","state":"expired"}});
        let view = reconcile(&mut previous, parse_feed(&feed, &expired, NOW + 60_000));
        assert!(view.window_expired);
        assert!(view.deadline_at_ms.is_none());
        assert!(view.confirmation.is_none());
        let view = reconcile(
            &mut previous,
            parse_feed(&feed, &Value::Null, NOW + 120_000),
        );
        assert!(view.window_expired);
        feed["events"][0]["observation_result"] = json!("reset_observed");
        feed["events"][0]["observed_at"] = json!("2026-12-01T12:02:00Z");
        let view = reconcile(&mut previous, parse_feed(&feed, &expired, NOW + 180_000));
        assert_eq!(view.confirmation, Some(AnnouncementConfirmation::Source));
    }

    #[test]
    fn malformed_feed_is_reported_as_an_error() {
        assert!(!parse_feed(&json!({"events": null}), &Value::Null, NOW).ok);
    }
}
