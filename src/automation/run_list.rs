//! Run-summary paging with the same timestamp semantics as `messages.list`.

use crate::paging::page_by_time;
use chrono::{DateTime, Utc};
use hodeco_contract::api::payloads::MessageTimeRange;
use hodeco_contract::domain::{MessageOrder, RunSummary};

/// Sorts and pages already-filtered summaries.
pub fn page_runs(
    runs: Vec<RunSummary>,
    from: Option<DateTime<Utc>>,
    until: Option<DateTime<Utc>>,
    order: MessageOrder,
    limit: usize,
) -> (Vec<RunSummary>, Option<MessageTimeRange>) {
    page_by_time(runs, from, until, order, limit, |run| run.time)
}
