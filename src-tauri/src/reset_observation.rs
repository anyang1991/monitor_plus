use crate::gpt::{GptSnapshot, WindowUsage};
use crate::tibo::{AnnouncementConfirmation, AnnouncementKind, TiboSnapshot};
use std::collections::HashSet;

const RESET_MARGIN_MS: u64 = 60_000;
const MAX_SAMPLE_GAP_MS: u64 = 2 * 60 * 60_000;
const EVIDENCE_LIFETIME_MS: u64 = 48 * 60 * 60_000;

struct Event {
    id: String,
    kind: AnnouncementKind,
    start_ms: u64,
    announced_at_ms: Option<u64>,
    confirmed_at_ms: Option<u64>,
}

struct QuotaBaseline {
    usage: WindowUsage,
    sampled_at_ms: u64,
    dropped_at_ms: Option<u64>,
}

#[derive(Default)]
pub struct ResetObservation {
    account_key: Option<String>,
    sampled_at_ms: u64,
    known_cards: HashSet<String>,
    previous_cards: Vec<(String, Option<u64>)>,
    cards_sampled_at_ms: Option<u64>,
    previous_plan: Option<String>,
    windows: [Option<QuotaBaseline>; 2],
    card_proof_ms: Option<u64>,
    quota_proof_ms: Option<u64>,
    attributed_card_ms: u64,
    attributed_quota_ms: u64,
    event: Option<Event>,
    superseded_events: HashSet<String>,
}

impl ResetObservation {
    pub fn apply(&mut self, gpt: &GptSnapshot, tibo: &mut TiboSnapshot) {
        // Account confirmations belong to this observer. Source confirmations come from the feed.
        if matches!(
            tibo.confirmation.as_ref(),
            Some(AnnouncementConfirmation::Account)
        ) {
            tibo.confirmation = None;
            tibo.confirmed_at_ms = None;
        }
        let account_key = gpt.account_key.as_deref().filter(|key| !key.is_empty());
        if self.account_key.as_deref() != account_key {
            *self = Self {
                account_key: account_key.map(str::to_owned),
                ..Self::default()
            };
        }
        if account_key.is_none() {
            return;
        }

        let current_event = self.select_event(tibo);
        self.observe(gpt, tibo);
        let Some(event) = self.event.as_mut().filter(|_| current_event) else {
            return;
        };

        let (proof_ms, attributed_ms) = match event.kind {
            AnnouncementKind::QuotaReset => (self.quota_proof_ms, &mut self.attributed_quota_ms),
            AnnouncementKind::BankedCard => (self.card_proof_ms, &mut self.attributed_card_ms),
        };
        let earliest = event
            .start_ms
            .max(self.sampled_at_ms.saturating_sub(EVIDENCE_LIFETIME_MS));
        let latest = self
            .sampled_at_ms
            .min(event.start_ms.saturating_add(EVIDENCE_LIFETIME_MS));
        if event.confirmed_at_ms.is_none()
            && !tibo.stale
            && let Some(at) =
                proof_ms.filter(|at| *at > *attributed_ms && (earliest..=latest).contains(at))
        {
            *attributed_ms = at;
            event.confirmed_at_ms = Some(at);
        }
        if let Some(at) = event.confirmed_at_ms {
            tibo.confirmation = Some(AnnouncementConfirmation::Account);
            tibo.confirmed_at_ms = Some(at);
        }
    }

    fn select_event(&mut self, tibo: &TiboSnapshot) -> bool {
        let Some(id) = tibo.event_id.as_deref().filter(|id| !id.is_empty()) else {
            return false;
        };
        let Some(kind) = tibo.event_kind else {
            return false;
        };
        if let Some(event) = self
            .event
            .as_mut()
            .filter(|event| event.id == id && event.kind == kind)
        {
            if !tibo.stale
                && let Some(start_ms) = tibo.evidence_start_ms
            {
                // Preserve the known start through outages and accept explicit corrections.
                event.start_ms = if tibo.effective_at_ms.is_some() {
                    start_ms
                } else {
                    start_ms.max(event.start_ms)
                };
            }
            if event.confirmed_at_ms.is_some_and(|at| at < event.start_ms) {
                event.confirmed_at_ms = None;
            }
            return true;
        }
        let Some(start_ms) = tibo.evidence_start_ms.filter(|&at| at > 0 && !tibo.stale) else {
            return false;
        };
        if let Some(event) = &self.event {
            let older_post = tibo
                .announced_at_ms
                .zip(event.announced_at_ms)
                .is_some_and(|(next, previous)| next < previous);
            if (older_post && tibo.confirmation == Some(AnnouncementConfirmation::Source))
                || self.superseded_events.contains(id)
            {
                return false;
            }
            self.superseded_events.insert(event.id.clone());
        }
        self.event = Some(Event {
            id: id.into(),
            kind,
            start_ms,
            announced_at_ms: tibo.announced_at_ms,
            confirmed_at_ms: None,
        });
        true
    }

    fn observe(&mut self, gpt: &GptSnapshot, tibo: &TiboSnapshot) {
        let now = gpt.fetched_at_ms;
        if now <= self.sampled_at_ms {
            return;
        }
        let before = self.sampled_at_ms;
        let adjacent = before > 0 && now - before <= MAX_SAMPLE_GAP_MS;
        self.sampled_at_ms = now;

        // The card request can succeed even when the usage request fails.
        let cards = &gpt.cards.cards;
        let complete =
            gpt.cards.error.is_none() && cards.iter().all(|card| !card.id.trim().is_empty());
        let recently_checked_cards = self
            .cards_sampled_at_ms
            .is_some_and(|at| now.saturating_sub(at) <= MAX_SAMPLE_GAP_MS);
        let last_card_read = self.cards_sampled_at_ms.unwrap_or(now);
        let may_have_redeemed = complete
            && self.previous_cards.iter().any(|(id, expiry)| {
                expiry.is_none_or(|at| at > last_card_read)
                    && cards.iter().all(|card| &card.id != id)
            });
        let needs_card_check = !complete
            && (self.cards_sampled_at_ms.is_none()
                || self
                    .previous_cards
                    .iter()
                    .any(|(_, expiry)| expiry.is_none_or(|at| at > last_card_read)));
        if complete {
            for card in cards {
                let new_id = self.known_cards.insert(card.id.clone());
                if card.expires_at_ms.is_some_and(|expiry| expiry <= now) {
                    continue;
                }
                let proof = match card.granted_at_ms {
                    Some(at) if at > 0 && at <= now => Some(at),
                    None if new_id && recently_checked_cards => Some(now),
                    _ => None,
                };
                self.card_proof_ms = self.card_proof_ms.max(proof);
            }
            self.cards_sampled_at_ms = Some(now);
            self.previous_cards = cards
                .iter()
                .map(|card| (card.id.clone(), card.expires_at_ms))
                .collect();
        }

        let plan_changed = self
            .previous_plan
            .as_ref()
            .zip(gpt.plan.as_ref())
            .is_some_and(|(previous, current)| previous != current);
        if gpt.ok {
            self.previous_plan = gpt.plan.clone();
        }

        let usage_now = gpt.usage_server_at_ms.unwrap_or(now);
        for (index, (duration, next)) in [(18_000, &gpt.five_hour), (604_800, &gpt.weekly)]
            .into_iter()
            .enumerate()
        {
            let next = next.as_ref().filter(|window| {
                gpt.ok
                    && window.window_secs == duration
                    && (0.0..=100.0).contains(&window.used_percent)
                    && window.reset_at_ms.is_none_or(|at| at > usage_now)
            });
            if adjacent
                && !may_have_redeemed
                && !plan_changed
                && let Some((old, new)) = self.windows[index].as_mut().zip(next)
                && now.saturating_sub(old.sampled_at_ms) <= MAX_SAMPLE_GAP_MS
                && !tibo
                    .previous_quota_reset_at_ms
                    .is_some_and(|at| old.sampled_at_ms < at && at <= now)
                && let Some(old_deadline) = old.usage.reset_at_ms
                && old_deadline > usage_now.saturating_add(RESET_MARGIN_MS)
                && old.usage.used_percent - new.used_percent >= 10.0
                && new.used_percent <= 5.0
            {
                let dropped_at = *old.dropped_at_ms.get_or_insert(now);
                let later_enough = old_deadline.saturating_add(RESET_MARGIN_MS);
                if needs_card_check
                    || new
                        .reset_at_ms
                        .is_none_or(|at| (old_deadline..later_enough).contains(&at))
                {
                    // After a reset, the new deadline can be absent until the first request.
                    continue;
                }
                if new.reset_at_ms.is_some_and(|at| at >= later_enough) {
                    self.quota_proof_ms = self.quota_proof_ms.max(Some(dropped_at));
                }
            }
            self.windows[index] =
                next.filter(|window| window.reset_at_ms.is_some())
                    .map(|window| QuotaBaseline {
                        usage: window.clone(),
                        sampled_at_ms: now,
                        dropped_at_ms: None,
                    });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reset_cards::ResetCard;
    use AnnouncementConfirmation::{Account, Source};
    use AnnouncementKind::{BankedCard, QuotaReset};

    const START: u64 = 2_000_000_000_000;
    const STEP: u64 = 90_000;
    const OLD_RESET: u64 = START + 10 * STEP;
    const NEW_RESET: u64 = START + 20 * STEP;

    fn event(id: &str, kind: AnnouncementKind, start: u64) -> TiboSnapshot {
        TiboSnapshot {
            ok: true,
            event_id: Some(id.into()),
            event_kind: Some(kind),
            evidence_start_ms: Some(start),
            ..Default::default()
        }
    }

    fn sample(at: u64) -> GptSnapshot {
        GptSnapshot {
            ok: true,
            configured: true,
            account_key: Some("account-a".into()),
            fetched_at_ms: at,
            ..Default::default()
        }
    }

    fn card(id: &str, granted_at_ms: Option<u64>) -> ResetCard {
        ResetCard {
            id: id.into(),
            label: "Fixture".into(),
            expires_at_ms: None,
            granted_at_ms,
        }
    }

    fn usage(used_percent: f64, reset_at_ms: u64, window_secs: u64) -> Option<WindowUsage> {
        Some(WindowUsage {
            used_percent,
            reset_at_ms: Some(reset_at_ms),
            window_secs,
        })
    }

    #[test]
    fn first_sample_uses_only_an_in_range_grant_time() {
        let now = START + STEP;
        for (grant, expected) in [
            (None, None),
            (Some(START - 1), None),
            (Some(now + 1), None),
            (Some(START), Some(START)),
        ] {
            let mut observer = ResetObservation::default();
            let mut feed = event("card-event", BankedCard, START);
            let mut gpt = sample(now);
            gpt.ok = false;
            gpt.cards.cards.push(card("card-a", grant));
            observer.apply(&gpt, &mut feed);
            assert_eq!(feed.confirmed_at_ms, expected);
            assert_eq!(feed.confirmation, expected.map(|_| Account));
        }
    }

    #[test]
    fn detects_a_new_id_even_when_a_different_card_disappears() {
        let mut observer = ResetObservation::default();
        let mut feed = event("card-event", BankedCard, START);
        let mut gpt = sample(START);
        gpt.cards.cards = vec![card("a", None), card("b", None)];
        observer.apply(&gpt, &mut feed);
        for (step, ids, expected) in [
            (1, vec!["b", "a"], None),
            (2, vec!["b"], None),
            (3, vec!["b", "a"], None),
            (4, vec!["a", "c"], Some(START + 4 * STEP)),
        ] {
            gpt.fetched_at_ms = START + step * STEP;
            gpt.cards.cards = ids.into_iter().map(|id| card(id, None)).collect();
            observer.apply(&gpt, &mut feed);
            assert_eq!(feed.confirmed_at_ms, expected);
        }
    }

    #[test]
    fn failed_card_request_does_not_create_an_empty_baseline() {
        let mut observer = ResetObservation::default();
        let mut feed = event("card-event", BankedCard, START);
        let mut gpt = sample(START);
        gpt.cards.error = Some("fixture failure".into());
        observer.apply(&gpt, &mut feed);
        gpt.fetched_at_ms += STEP;
        gpt.cards.error = None;
        gpt.cards.cards.push(card("already-there", None));
        observer.apply(&gpt, &mut feed);
        assert_eq!(feed.confirmation, None);
        gpt.fetched_at_ms += STEP;
        gpt.cards.cards.push(card("new", None));
        observer.apply(&gpt, &mut feed);
        assert_eq!(feed.confirmed_at_ms, Some(gpt.fetched_at_ms));
    }

    #[test]
    fn quota_requires_a_continuous_early_drop_and_changed_reset_time() {
        let next_at = START + STEP;
        for (name, at, used, next_reset, duration, ok, has_baseline, expected) in [
            ("early", next_at, 2.0, NEW_RESET, 18_000, true, true, true),
            (
                "natural", OLD_RESET, 2.0, NEW_RESET, 18_000, true, true, false,
            ),
            (
                "near boundary",
                OLD_RESET - 1_000,
                2.0,
                NEW_RESET,
                18_000,
                true,
                true,
                false,
            ),
            (
                "refresh", next_at, 2.0, OLD_RESET, 18_000, true, true, false,
            ),
            (
                "timestamp jitter",
                next_at,
                2.0,
                OLD_RESET + 1_000,
                18_000,
                true,
                true,
                false,
            ),
            (
                "timestamp only",
                next_at,
                70.0,
                NEW_RESET,
                18_000,
                true,
                true,
                false,
            ),
            (
                "wrong window",
                next_at,
                2.0,
                NEW_RESET,
                604_800,
                true,
                true,
                false,
            ),
            (
                "failed request",
                next_at,
                2.0,
                NEW_RESET,
                18_000,
                false,
                true,
                false,
            ),
            (
                "stale deadline",
                next_at,
                2.0,
                next_at,
                18_000,
                true,
                true,
                false,
            ),
            (
                "no baseline",
                next_at,
                2.0,
                NEW_RESET,
                18_000,
                true,
                false,
                false,
            ),
        ] {
            let mut observer = ResetObservation::default();
            let mut feed = event("quota-event", QuotaReset, START);
            let mut first = sample(START);
            first.five_hour = has_baseline
                .then(|| usage(75.0, OLD_RESET, 18_000))
                .flatten();
            observer.apply(&first, &mut feed);
            assert_eq!(feed.confirmation, None, "{name}");
            let mut second = sample(at);
            second.ok = ok;
            second.five_hour = usage(used, next_reset, duration);
            second.cards.error = Some("fixture failure".into());
            observer.apply(&second, &mut feed);
            assert_eq!(feed.confirmed_at_ms, expected.then_some(at), "{name}");
        }
    }

    #[test]
    fn old_proof_is_not_inherited_and_same_event_account_confirmation_is_sticky() {
        let mut observer = ResetObservation::default();
        let mut gpt = sample(START);
        gpt.weekly = usage(75.0, OLD_RESET, 604_800);
        let mut first = event("first", QuotaReset, START);
        observer.apply(&gpt, &mut first);
        gpt.fetched_at_ms += STEP;
        gpt.weekly = usage(2.0, NEW_RESET, 604_800);
        observer.apply(&gpt, &mut first);
        assert_eq!(first.confirmation, Some(Account));

        let mut refresh = event("first", QuotaReset, START);
        refresh.confirmation = Some(Source);
        refresh.confirmed_at_ms = Some(START + 2 * STEP);
        gpt.fetched_at_ms += STEP;
        gpt.ok = false;
        observer.apply(&gpt, &mut refresh);
        assert_eq!(refresh.confirmation, Some(Account));
        assert_eq!(refresh.confirmed_at_ms, Some(START + STEP));

        let mut second = event("second", QuotaReset, START);
        observer.apply(&gpt, &mut second);
        assert_eq!(second.confirmation, None);
        gpt.fetched_at_ms += STEP;
        gpt.ok = true;
        gpt.weekly = usage(75.0, OLD_RESET, 604_800);
        observer.apply(&gpt, &mut second);
        gpt.fetched_at_ms += STEP;
        gpt.weekly = usage(2.0, NEW_RESET, 604_800);
        first.confirmation = Some(Source);
        first.confirmed_at_ms = Some(START + STEP);
        observer.apply(&gpt, &mut first);
        assert_eq!(first.confirmation, Some(Source));
        observer.apply(&gpt, &mut second);
        assert_eq!(second.confirmed_at_ms, Some(gpt.fetched_at_ms));

        gpt.account_key = Some("account-b".into());
        gpt.fetched_at_ms += STEP;
        observer.apply(&gpt, &mut second);
        assert_eq!(second.confirmation, None);
        assert_eq!(second.confirmed_at_ms, None);
    }

    #[test]
    fn delayed_feed_only_accepts_recent_evidence_of_the_same_kind() {
        for (kind, start, delay, expected) in [
            (BankedCard, START, STEP, Some(START)),
            (QuotaReset, START, STEP, None),
            (BankedCard, START + 1, STEP, None),
            (BankedCard, START, EVIDENCE_LIFETIME_MS + 1, None),
        ] {
            let mut observer = ResetObservation::default();
            let mut gpt = sample(START);
            gpt.cards.cards.push(card("a", Some(START)));
            observer.apply(&gpt, &mut TiboSnapshot::default());
            gpt.fetched_at_ms += delay;
            let mut feed = event("late", kind, start);
            observer.apply(&gpt, &mut feed);
            assert_eq!(feed.confirmed_at_ms, expected);
        }
    }

    #[test]
    fn early_quota_drop_survives_a_late_refresh_timestamp() {
        for interim_deadline in [None, Some(OLD_RESET), Some(OLD_RESET + 1000)] {
            let mut observer = ResetObservation::default();
            let mut feed = event("quota-event", QuotaReset, START);

            let mut first = sample(START);
            first.weekly = usage(65.0, OLD_RESET, 604_800);
            observer.apply(&first, &mut feed);

            let mut interim = sample(START + STEP);
            interim.weekly = Some(WindowUsage {
                used_percent: 0.0,
                reset_at_ms: interim_deadline,
                window_secs: 604_800,
            });
            observer.apply(&interim, &mut feed);
            assert_eq!(feed.confirmation, None);

            let mut recovered = sample(START + 2 * STEP);
            recovered.weekly = usage(1.0, NEW_RESET, 604_800);
            observer.apply(&recovered, &mut feed);
            assert_eq!(feed.confirmed_at_ms, Some(interim.fetched_at_ms));
        }
    }

    #[test]
    fn card_comparison_survives_an_independent_request_failure() {
        let mut observer = ResetObservation::default();
        let mut feed = event("card-event", BankedCard, START);
        let mut gpt = sample(START);
        gpt.ok = false;
        observer.apply(&gpt, &mut feed);
        gpt.fetched_at_ms += STEP;
        gpt.cards.error = Some("fixture failure".into());
        observer.apply(&gpt, &mut feed);
        gpt.fetched_at_ms += STEP;
        gpt.cards.error = None;
        gpt.cards.cards.push(card("new", None));
        observer.apply(&gpt, &mut feed);
        assert_eq!(feed.confirmed_at_ms, Some(gpt.fetched_at_ms));
    }

    #[test]
    fn a_stale_feed_never_spends_evidence_from_the_next_announcement() {
        let mut observer = ResetObservation::default();
        let mut old = event("old", BankedCard, START);
        let mut gpt = sample(START);
        observer.apply(&gpt, &mut old);
        old.stale = true;
        gpt.fetched_at_ms += STEP;
        gpt.cards.cards.push(card("new", Some(gpt.fetched_at_ms)));
        observer.apply(&gpt, &mut old);
        assert!(old.confirmation.is_none());
        let mut next = event("next", BankedCard, START + 1);
        observer.apply(&gpt, &mut next);
        assert_eq!(next.confirmation, Some(Account));
    }

    #[test]
    fn skipping_to_a_different_kind_does_not_make_old_proof_available_again() {
        let mut observer = ResetObservation::default();
        let mut gpt = sample(START + STEP);
        gpt.cards
            .cards
            .push(card("first-card", Some(gpt.fetched_at_ms)));
        let mut first = event("first", BankedCard, START);
        observer.apply(&gpt, &mut first);
        assert_eq!(first.confirmation, Some(Account));
        observer.apply(&gpt, &mut event("quota", QuotaReset, START + 1));
        let mut second = event("second", BankedCard, START + 2);
        observer.apply(&gpt, &mut second);
        assert!(second.confirmation.is_none());
    }

    #[test]
    fn checks_for_card_redemption_after_an_outage_before_confirming_a_reset() {
        for redeemed in [false, true] {
            let mut observer = ResetObservation::default();
            let mut feed = event("quota", QuotaReset, START);
            let mut gpt = sample(START);
            gpt.weekly = usage(65.0, OLD_RESET, 604_800);
            gpt.cards.cards.push(card("coupon", None));
            observer.apply(&gpt, &mut feed);

            gpt.fetched_at_ms += STEP;
            let first_drop = gpt.fetched_at_ms;
            gpt.weekly = usage(1.0, NEW_RESET, 604_800);
            gpt.cards.cards.clear();
            gpt.cards.error = Some("fixture failure".into());
            observer.apply(&gpt, &mut feed);
            assert!(feed.confirmation.is_none());

            gpt.fetched_at_ms += STEP;
            gpt.cards.error = None;
            if !redeemed {
                gpt.cards.cards.push(card("coupon", None));
            }
            observer.apply(&gpt, &mut feed);
            assert_eq!(feed.confirmed_at_ms, (!redeemed).then_some(first_drop));
        }
    }

    #[test]
    fn a_slow_local_clock_does_not_confirm_a_natural_rollover() {
        let mut observer = ResetObservation::default();
        let mut feed = event("quota", QuotaReset, START);
        let mut gpt = sample(OLD_RESET - 2 * STEP);
        gpt.weekly = usage(65.0, OLD_RESET, 604_800);
        gpt.usage_server_at_ms = Some(OLD_RESET - STEP);
        observer.apply(&gpt, &mut feed);
        gpt.fetched_at_ms = OLD_RESET - STEP;
        gpt.usage_server_at_ms = Some(OLD_RESET);
        gpt.weekly = usage(1.0, NEW_RESET, 604_800);
        observer.apply(&gpt, &mut feed);
        assert!(feed.confirmation.is_none());
    }

    #[test]
    fn fresh_earlier_effective_time_can_pick_up_existing_proof() {
        let mut observer = ResetObservation::default();
        let mut gpt = sample(START);
        let mut banked = event("banked", BankedCard, START + 4 * STEP);
        observer.apply(&gpt, &mut banked);
        gpt.fetched_at_ms += 2 * STEP;
        gpt.cards.cards.push(card("new", Some(gpt.fetched_at_ms)));
        observer.apply(&gpt, &mut banked);
        assert!(banked.confirmation.is_none());
        banked.effective_at_ms = Some(START + STEP);
        banked.evidence_start_ms = banked.effective_at_ms;
        observer.apply(&gpt, &mut banked);
        assert_eq!(banked.confirmation, Some(Account));
    }

    #[test]
    fn a_redemption_or_previous_round_does_not_confirm_the_next_reset() {
        for case in [
            "card disappeared",
            "previous round",
            "different plan",
            "earlier deadline",
        ] {
            let mut observer = ResetObservation::default();
            let mut feed = event("quota-event", QuotaReset, START);
            let mut first = sample(START);
            first.weekly = usage(75.0, OLD_RESET, 604_800);
            first.plan = Some("Plus".into());
            first.cards.cards.push(card("coupon", None));
            observer.apply(&first, &mut feed);

            let mut second = first;
            second.fetched_at_ms += STEP;
            second.weekly = usage(2.0, NEW_RESET, 604_800);
            match case {
                "card disappeared" => second.cards.cards.clear(),
                "previous round" => {
                    feed.last_observed = Some(crate::tibo::ObservedAnnouncement {
                        kind: BankedCard,
                        at_ms: START + 2,
                    });
                    feed.previous_quota_reset_at_ms = Some(START + 1);
                }
                "different plan" => second.plan = Some("Pro".into()),
                "earlier deadline" => second.weekly = usage(2.0, OLD_RESET - STEP, 604_800),
                _ => unreachable!(),
            }
            observer.apply(&second, &mut feed);
            assert_eq!(feed.confirmation, None, "{case}");
        }
    }

    #[test]
    fn a_new_card_can_be_confirmed_when_its_announcement_arrives_late() {
        let mut observer = ResetObservation::default();
        let mut first = sample(START);
        let mut reset = event("quota-event", QuotaReset, START);
        observer.apply(&first, &mut reset);
        first.fetched_at_ms += STEP;
        first
            .cards
            .cards
            .push(card("new", Some(first.fetched_at_ms)));
        observer.apply(&first, &mut reset);

        let mut banked = event("banked-event", BankedCard, START + 1);
        observer.apply(&first, &mut banked);
        assert_eq!(banked.confirmation, Some(Account));
    }

    #[test]
    fn late_previous_completion_raises_the_evidence_floor() {
        let mut observer = ResetObservation::default();
        let mut gpt = sample(START);
        gpt.cards.cards.push(card("old", Some(START)));
        let mut feed = event("new", BankedCard, START);
        observer.apply(&gpt, &mut feed);
        assert_eq!(feed.confirmation, Some(Account));

        gpt.fetched_at_ms += STEP;
        feed.evidence_start_ms = Some(START + 1);
        observer.apply(&gpt, &mut feed);
        assert_eq!(feed.confirmation, None);
        gpt.fetched_at_ms += STEP;
        gpt.cards.cards.push(card("new", Some(gpt.fetched_at_ms)));
        observer.apply(&gpt, &mut feed);
        assert_eq!(feed.confirmed_at_ms, Some(gpt.fetched_at_ms));
    }
}
