//! Shared timestamp paging for messages, task runs, and state logs.
//!
//! `from` is inclusive and `until` is exclusive. The returned `next` value is a
//! complete bound pair that the client sends back unchanged.

use chrono::{DateTime, TimeDelta, Utc};
use hodeco_contract::api::payloads::MessageTimeRange;
use hodeco_contract::domain::MessageOrder;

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
    items.sort_by_key(|item| time(item));

    let limit = limit.max(1);
    let has_more = items.len() > limit;
    let page = match order {
        MessageOrder::NewestFirst => {
            let older = items.len().saturating_sub(limit);
            items.drain(..older);
            items.reverse();
            items
        }
        MessageOrder::OldestFirst => {
            items.truncate(limit);
            items
        }
    };

    let next = if has_more {
        page.last()
            .map(|item| next_bounds(order, from, until, time(item)))
    } else {
        None
    };
    (page, next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hodeco_contract::domain::{RunOutcome, RunSummary, TriggerRef, TriggerType};
    use uuid::Uuid;

    fn run(time: i64) -> RunSummary {
        RunSummary {
            id: Uuid::new_v4(),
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
}
