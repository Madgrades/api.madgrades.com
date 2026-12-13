//! A course search's page, read from its parts' statements at once.

use sqlx::{FromRow, sqlite::SqliteRow};

use super::{Database, Error, Paging, Plan, Result};

/// Each of `plans`' counts, and `paging`'s page of their rows, the parts'
/// in order.
///
/// The statements run at once, on their own connections, so a search waits
/// on its slowest statement rather than their sum: every part's count, with
/// the first part's rows, which start where the page does; then the rows of
/// the later parts the page reaches, which the counts of the parts before
/// them say where to start. Reading a part needs only the counts before it,
/// so the last part's count, the broadest and slowest, runs alongside those
/// reads rather than ahead of them, when it counts from the FTS5 table
/// alone. A filtered count reads each match's course as a read does, so it
/// runs with the others and saves reading a last part with no match.
pub(super) async fn counted_page<T>(
    db: &Database,
    select: &'static str,
    plans: &[Plan],
    paging: &Paging,
) -> Result<(Vec<usize>, Vec<T>)>
where
    T: for<'r> FromRow<'r, SqliteRow> + Send + Unpin,
{
    let (last, before_last) = match plans.split_last() {
        Some((last, before)) if last.counts_apart() => (std::slice::from_ref(last), before),
        _ => (&[][..], plans),
    };
    // The page's rows and one more, to tell whether there's a next page.
    let wanted = paging.limit + 1;
    let first = plans
        .first()
        .map(|plan| plan.clone().with_page(paging.offset, wanted - 1));
    let page = async {
        // Boxed, as each joins four statements' futures, too large to nest.
        let (counts, mut items) = tokio::try_join!(
            Box::pin(counts(db, select, before_last)),
            Box::pin(rows::<T>(db, select, first.as_slice())),
        )?;
        let (mut total, mut reads) = (counts.first().copied().unwrap_or(0), Vec::new());
        let mut read = items.len();
        for (i, plan) in plans.iter().enumerate().skip(1) {
            let start = paging.offset.saturating_sub(total);
            // The last part's count may not be known yet; its rows stop
            // where it ends, and no part after it needs to know how many it
            // gave.
            let count = counts.get(i).copied().unwrap_or(usize::MAX);
            if read < wanted && start < count {
                // As many as the part has from `start`, up to what the page lacks.
                let take = (wanted - read).min(count - start);
                reads.push(plan.clone().with_page(start, take - 1));
                read += take;
            }
            total = total.saturating_add(counts.get(i).copied().unwrap_or(0));
        }
        items.extend(Box::pin(rows::<T>(db, select, &reads)).await?);
        Ok::<_, Error>((counts, items))
    };
    let ((mut counts, items), last_count) =
        tokio::try_join!(Box::pin(page), Box::pin(counts(db, select, last)))?;
    counts.extend(last_count);
    Ok((counts, items))
}

/// How many rows each of `plans` matches, counted at once. A search has at
/// most four parts (`tiers::Match`), so a statement for each runs at once.
async fn counts(db: &Database, select: &'static str, plans: &[Plan]) -> Result<Vec<usize>> {
    async fn count(db: &Database, select: &'static str, plan: Option<&Plan>) -> Result<usize> {
        match plan {
            Some(plan) => Ok(usize::try_from(plan.count(db, select).await?).unwrap_or(usize::MAX)),
            None => Ok(0),
        }
    }
    let mut counts = Vec::with_capacity(plans.len());
    for chunk in plans.chunks(4) {
        let (a, b, c, d) = tokio::try_join!(
            count(db, select, chunk.first()),
            count(db, select, chunk.get(1)),
            count(db, select, chunk.get(2)),
            count(db, select, chunk.get(3)),
        )?;
        counts.extend([a, b, c, d].into_iter().take(chunk.len()));
    }
    Ok(counts)
}

/// Each of `plans`' rows, read at once, in order, as [`counts`] counts them.
async fn rows<T>(db: &Database, select: &'static str, plans: &[Plan]) -> Result<Vec<T>>
where
    T: for<'r> FromRow<'r, SqliteRow> + Send + Unpin,
{
    async fn read<T>(db: &Database, select: &'static str, plan: Option<&Plan>) -> Result<Vec<T>>
    where
        T: for<'r> FromRow<'r, SqliteRow> + Send + Unpin,
    {
        match plan {
            Some(plan) => plan.rows(db, select).await,
            None => Ok(Vec::new()),
        }
    }
    let mut rows = Vec::new();
    for chunk in plans.chunks(4) {
        let (a, b, c, d) = tokio::try_join!(
            read(db, select, chunk.first()),
            read(db, select, chunk.get(1)),
            read(db, select, chunk.get(2)),
            read(db, select, chunk.get(3)),
        )?;
        rows.extend([a, b, c, d].into_iter().flatten());
    }
    Ok(rows)
}
