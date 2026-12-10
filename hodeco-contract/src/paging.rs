//! Shared timestamp paging for messages, task runs, and state logs.
//!
//! `from` is inclusive and `until` is exclusive. The returned `next` value is a
//! complete bound pair that the client sends back unchanged.

use crate::api::payloads::MessageTimeRange;
use crate::domain::MessageOrder;
use chrono::{DateTime, TimeDelta, Utc};

const DEFAULT_PAGE_LIMIT: u32 = 100;
const MAX_PAGE_LIMIT: u32 = 10_000;

pub fn page_limit(limit: Option<u32>) -> usize {
    limit.unwrap_or(DEFAULT_PAGE_LIMIT).clamp(1, MAX_PAGE_LIMIT) as usize
}

pub fn empty_range(from: Option<DateTime<Utc>>, until: Option<DateTime<Utc>>) -> bool {
    from.is_some_and(|from| until.is_some_and(|until| from >= until))
}

pub fn contains(
    time: DateTime<Utc>,
    from: Option<DateTime<Utc>>,
    until: Option<DateTime<Utc>>,
) -> bool {
    from.is_none_or(|from| time >= from) && until.is_none_or(|until| time < until)
}

/// Computes the paging bounds that continue after `last` in `order`.
pub fn next_bounds(
    order: MessageOrder,
    from: Option<DateTime<Utc>>,
    until: Option<DateTime<Utc>>,
    last: DateTime<Utc>,
) -> MessageTimeRange {
    match order {
        MessageOrder::NewestFirst => MessageTimeRange {
            from,
            until: Some(last),
        },
        MessageOrder::OldestFirst => MessageTimeRange {
            from: last.checked_add_signed(TimeDelta::nanoseconds(1)).or(from),
            until,
        },
    }
}

/// A time-ordered window with the matching total and absolute row position.
#[derive(Debug, Clone)]
pub struct TimedWindow<T> {
    pub items: Vec<T>,
    pub total: u64,
    /// Zero-based oldest-first index of the lowest row covered by the window.
    /// This is the first item in oldest-first order and the last item in
    /// newest-first order.
    pub position: u64,
}

/// Sorts an already-filtered collection by timestamp and selects one offset
/// window in the requested direction. Shared by message, task, and state
/// history so their paging semantics cannot drift.
pub fn window_by_time<T>(
    mut items: Vec<T>,
    order: MessageOrder,
    offset: u64,
    limit: usize,
    time: impl Fn(&T) -> DateTime<Utc>,
) -> TimedWindow<T> {
    items.sort_by_key(|item| time(item));
    window_sorted_by_time(items, order, offset, limit)
}

/// Selects one offset window from items that are already in ascending time
/// order. This avoids a redundant sort for per-partition history scans.
pub fn window_sorted_by_time<T>(
    mut items: Vec<T>,
    order: MessageOrder,
    offset: u64,
    limit: usize,
) -> TimedWindow<T> {
    let total = items.len();
    let start = usize::try_from(offset).unwrap_or(usize::MAX).min(total);
    let end = start.saturating_add(limit.max(1)).min(total);
    let position = match order {
        MessageOrder::OldestFirst => start,
        MessageOrder::NewestFirst => total.saturating_sub(end),
    };

    if order == MessageOrder::NewestFirst {
        items.reverse();
    }
    items.truncate(end);
    items.drain(..start);

    TimedWindow {
        items,
        total: total as u64,
        position: position as u64,
    }
}

/// Sorts, bounds, and pages an already-filtered collection by timestamp.
pub fn page_by_time<T>(
    mut items: Vec<T>,
    from: Option<DateTime<Utc>>,
    until: Option<DateTime<Utc>>,
    order: MessageOrder,
    limit: usize,
    time: impl Fn(&T) -> DateTime<Utc>,
) -> (Vec<T>, Option<MessageTimeRange>) {
    if empty_range(from, until) {
        return (Vec::new(), None);
    }

    items.retain(|item| contains(time(item), from, until));
    let limit = limit.max(1);
    let window = window_by_time(items, order, 0, limit, &time);
    let next = (window.total > limit as u64)
        .then(|| {
            window
                .items
                .last()
                .map(|item| next_bounds(order, from, until, time(item)))
        })
        .flatten();
    (window.items, next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{RunOutcome, RunSummary, TriggerRef, TriggerType};
    use uuid::Uuid;

    fn run(time: i64) -> RunSummary {
        RunSummary {
            id: Uuid::from_u128(time as u128),
            task_id: "task".to_string(),
            time: DateTime::from_timestamp(time, 0).unwrap(),
            started_at: DateTime::from_timestamp(time, 0).unwrap(),
            delayed_until: None,
            finished_at: DateTime::from_timestamp(time + 1, 0).unwrap(),
            trigger: TriggerRef {
                id: "manual".to_string(),
                kind: TriggerType::Manual,
            },
            outcome: RunOutcome::Succeeded,
            action_count: 0,
            next_count: 0,
            error: None,
        }
    }

    #[test]
    fn newest_first_keeps_the_lower_bound_in_next() {
        let runs = (0..5).map(run).collect();
        let from = DateTime::from_timestamp(0, 0).unwrap();
        let (page, next) = page_by_time(
            runs,
            Some(from),
            None,
            MessageOrder::NewestFirst,
            2,
            |run| run.time,
        );
        assert_eq!(page.len(), 2);
        assert_eq!(page[0].time.timestamp(), 4);
        assert_eq!(page[1].time.timestamp(), 3);
        let next = next.unwrap();
        assert_eq!(next.from, Some(from));
        assert_eq!(next.until.unwrap().timestamp(), 3);
    }

    #[test]
    fn oldest_first_keeps_the_upper_bound_in_next() {
        let runs = (0..5).map(run).collect();
        let until = DateTime::from_timestamp(5, 0).unwrap();
        let (page, next) = page_by_time(
            runs,
            None,
            Some(until),
            MessageOrder::OldestFirst,
            2,
            |run| run.time,
        );
        assert_eq!(page.len(), 2);
        let next = next.unwrap();
        assert_eq!(next.from.unwrap().timestamp(), 1);
        assert_eq!(next.until, Some(until));
    }

    #[test]
    fn sorted_windows_match_sorting_windows() {
        let runs: Vec<_> = (0..7).map(run).collect();
        for order in [MessageOrder::OldestFirst, MessageOrder::NewestFirst] {
            for offset in 0..10 {
                for limit in 1..5 {
                    let sorted = window_sorted_by_time(runs.clone(), order, offset, limit);
                    let expected =
                        window_by_time(runs.clone(), order, offset, limit, |run| run.time);
                    assert_eq!(sorted.total, expected.total);
                    assert_eq!(sorted.position, expected.position);
                    assert_eq!(
                        sorted.items.iter().map(|run| run.id).collect::<Vec<_>>(),
                        expected.items.iter().map(|run| run.id).collect::<Vec<_>>()
                    );
                }
            }
        }
    }

    #[test]
    fn windows_report_total_and_absolute_position_in_both_directions() {
        let runs: Vec<_> = (0..5).map(run).collect();
        let oldest = window_by_time(runs.clone(), MessageOrder::OldestFirst, 1, 2, |run| {
            run.time
        });
        assert_eq!(oldest.total, 5);
        assert_eq!(oldest.position, 1);
        assert_eq!(
            oldest
                .items
                .iter()
                .map(|run| run.time.timestamp())
                .collect::<Vec<_>>(),
            vec![1, 2]
        );

        let newest = window_by_time(runs, MessageOrder::NewestFirst, 1, 2, |run| run.time);
        assert_eq!(newest.total, 5);
        assert_eq!(newest.position, 2);
        assert_eq!(
            newest
                .items
                .iter()
                .map(|run| run.time.timestamp())
                .collect::<Vec<_>>(),
            vec![3, 2]
        );
    }
}
