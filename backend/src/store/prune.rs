//! Pruning the market makers' dead quotes.
//!
//! The stock market makers (`mm`) and the futures market maker (`fmm`) requote every few seconds, and
//! each quote is a row in `orders` / `futures_orders` that is kept after it is cancelled. By late
//! November 2026 these were ~70% of the game database (9 million rows, almost all cancelled without a
//! fill). Nothing reads a closed order of theirs: the engine keeps only open orders in memory, trades
//! point at filled orders, and the order history in the API is a player's own. So the ones that were
//! cancelled with nothing filled, and closed before the cutoff, are deleted (with their `margin_orders`
//! row: the market makers' sells are tagged `short_sell`). Orders that filled even a share stay.
//!
//! Runs in small transactions on its own connection, so the persister (which writes every 50 ms) and the
//! readers only wait for one batch at a time.

use rusqlite::{params, Connection};

use super::DbResult;

/// Rows deleted per transaction.
const BATCH: usize = 20_000;

/// What one prune removed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Pruned {
    pub orders: usize,
    pub margin_orders: usize,
    pub futures_orders: usize,
}

/// Delete the market makers' orders that were cancelled with nothing filled and last updated before
/// `before` (a date `YYYY-MM-DD` or a timestamp in the same ISO form as `updated_at`; the comparison is
/// on the text, so `2026-11-27` keeps everything updated on the 27th or later).
pub fn prune_market_maker_orders(conn: &mut Connection, before: &str) -> DbResult<Pruned> {
    let mut out = Pruned::default();
    loop {
        let tx = conn.transaction()?;
        let ids: Vec<i64> = tx
            .prepare_cached(
                "SELECT o.id FROM orders o
                 WHERE o.account_id IN (SELECT id FROM accounts WHERE kind='mm')
                   AND o.status='cancelled' AND o.filled=0 AND o.updated_at < ?
                 LIMIT ?",
            )?
            .query_map(params![before, BATCH as i64], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        if ids.is_empty() {
            break;
        }
        {
            let mut del_m = tx.prepare_cached("DELETE FROM margin_orders WHERE order_id=?")?;
            let mut del_o = tx.prepare_cached("DELETE FROM orders WHERE id=?")?;
            for id in &ids {
                out.margin_orders += del_m.execute([id])?;
                out.orders += del_o.execute([id])?;
            }
        }
        tx.commit()?;
        if ids.len() < BATCH {
            break;
        }
    }
    if !super::table_exists(conn, "futures_orders")? {
        return Ok(out);
    }
    loop {
        let tx = conn.transaction()?;
        let n = tx.prepare_cached(
            "DELETE FROM futures_orders WHERE id IN (
                 SELECT f.id FROM futures_orders f
                 WHERE f.account_id IN (SELECT id FROM accounts WHERE kind='fmm')
                   AND f.status='cancelled' AND f.filled=0 AND f.updated_at < ?
                 LIMIT ?)",
        )?
        .execute(params![before, BATCH as i64])?;
        tx.commit()?;
        out.futures_orders += n;
        if n < BATCH {
            break;
        }
    }
    Ok(out)
}

/// The cutoff for keeping `days` days before `day` (`YYYY-MM-DD`): `day` minus `days`, so with 3 the
/// orders closed on the three days before `day` and on `day` itself stay.
pub fn cutoff(day: &str, days: u32) -> Option<String> {
    let d = chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()?;
    Some((d - chrono::Duration::days(days as i64)).format("%Y-%m-%d").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE accounts (id INTEGER PRIMARY KEY, kind TEXT);
             CREATE TABLE orders (id INTEGER PRIMARY KEY, account_id INTEGER, company_id INTEGER, side TEXT,
                 kind TEXT, price INTEGER, qty INTEGER, filled INTEGER, frozen INTEGER, status TEXT,
                 created_at TEXT, updated_at TEXT);
             CREATE TABLE margin_orders (order_id INTEGER PRIMARY KEY, mode TEXT, from_locked INTEGER);
             CREATE TABLE futures_orders (id INTEGER PRIMARY KEY, account_id INTEGER, contract_id INTEGER,
                 side TEXT, kind TEXT, price INTEGER, qty INTEGER, filled INTEGER, frozen INTEGER, status TEXT,
                 created_at TEXT, updated_at TEXT);
             INSERT INTO accounts VALUES (1, 'mm'), (2, 'player'), (3, 'fmm'), (4, 'npc');",
        )
        .unwrap();
        c
    }

    fn order(c: &Connection, table: &str, id: i64, acct: i64, filled: i64, status: &str, at: &str) {
        c.execute(
            &format!("INSERT INTO {table} VALUES (?, ?, 1, 'sell', 'limit', 100, 10, ?, 0, ?, ?, ?)"),
            params![id, acct, filled, status, at, at],
        )
        .unwrap();
    }

    fn ids(c: &Connection, table: &str) -> Vec<i64> {
        c.prepare(&format!("SELECT rowid FROM {table} ORDER BY rowid"))
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    #[test]
    fn removes_only_unfilled_cancelled_market_maker_orders_before_the_cutoff() {
        let mut c = db();
        let old = "2026-11-20T10:00:00+08:00";
        let new = "2026-11-27T00:00:01+08:00";
        order(&c, "orders", 1, 1, 0, "cancelled", old); // gone
        order(&c, "orders", 2, 1, 3, "cancelled", old); // part-filled: stays
        order(&c, "orders", 3, 1, 10, "filled", old); // filled: stays
        order(&c, "orders", 4, 1, 0, "open", old); // open: stays
        order(&c, "orders", 5, 1, 0, "cancelled", new); // after the cutoff: stays
        order(&c, "orders", 6, 2, 0, "cancelled", old); // a player's: stays
        order(&c, "orders", 7, 4, 0, "cancelled", old); // an NPC's: stays
        c.execute_batch("INSERT INTO margin_orders VALUES (1, 'short_sell', 0), (2, 'short_sell', 0)").unwrap();
        order(&c, "futures_orders", 1, 3, 0, "cancelled", old); // gone
        order(&c, "futures_orders", 2, 3, 1, "cancelled", old);
        order(&c, "futures_orders", 3, 2, 0, "cancelled", old);
        order(&c, "futures_orders", 4, 3, 0, "cancelled", new);

        let p = prune_market_maker_orders(&mut c, "2026-11-27").unwrap();
        assert_eq!(p, Pruned { orders: 1, margin_orders: 1, futures_orders: 1 });
        assert_eq!(ids(&c, "orders"), vec![2, 3, 4, 5, 6, 7]);
        assert_eq!(ids(&c, "margin_orders"), vec![2]);
        assert_eq!(ids(&c, "futures_orders"), vec![2, 3, 4]);
        // a second run finds nothing
        assert_eq!(prune_market_maker_orders(&mut c, "2026-11-27").unwrap(), Pruned::default());
    }

    #[test]
    fn works_across_batches() {
        let mut c = db();
        let tx = c.transaction().unwrap();
        for id in 1..=(BATCH as i64 * 2 + 5) {
            order(&tx, "orders", id, 1, 0, "cancelled", "2026-11-01T00:00:00+08:00");
            order(&tx, "futures_orders", id, 3, 0, "cancelled", "2026-11-01T00:00:00+08:00");
        }
        tx.commit().unwrap();
        let p = prune_market_maker_orders(&mut c, "2026-11-02").unwrap();
        assert_eq!((p.orders, p.futures_orders), (BATCH * 2 + 5, BATCH * 2 + 5));
        assert!(ids(&c, "orders").is_empty());
    }

    #[test]
    fn cutoff_counts_back_whole_days() {
        assert_eq!(cutoff("2026-11-28", 3).as_deref(), Some("2026-11-25"));
        assert_eq!(cutoff("bad", 3), None);
    }
}
