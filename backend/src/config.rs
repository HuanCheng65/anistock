//! Game configuration (port of `server/config.py`) and the game clock.
//!
//! `server/game.toml` names a base parameter file (`sim/params_recommended.toml`); its `[overrides]`
//! table is applied on top by dotted path, exactly like v1, so the game and the simulation share one
//! source of truth. Environment overrides: `ANISTOCK_DB`, `ANISTOCK_GAME_DB`, `ANISTOCK_SECRET`,
//! `ANISTOCK_INVITE`, `ANISTOCK_QQ_BOT_URL`, `ANISTOCK_CONTACT_EMAIL`, `ANISTOCK_ALWAYS_OPEN=1`, `ANISTOCK_NO_LOOPS=1`, plus `ANISTOCK_ROOT` (repository root;
//! found automatically otherwise).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use serde::Deserialize;

use crate::exchange::{Fees, Rules};

#[derive(Debug, Clone, Deserialize)]
pub struct GameRules {
    pub timezone: String,
    pub initial_cash: f64,
    pub auction_start: String,
    pub trading_open: String,
    /// end of continuous trading; earlier than `trading_open` means the next morning (night session)
    pub trading_close: String,
    /// when the trading day changes (`Clock::today`): a trade at 01:30 belongs to the previous day's
    /// session when this is 04:00. Absent: midnight (v1).
    #[serde(default = "midnight")]
    pub day_rollover: String,
    pub daily_step_at: String,
    pub vcm_threshold: f64,
    pub vcm_window_min: i64,
    pub vcm_cool_min: i64,
    pub commission: f64,
    pub stamp_duty: f64,
    pub dividend_tax: Vec<(f64, f64)>,
    pub transfer_ratio: f64,
    pub delist_after_weeks: i64,
    pub delist_revenue_share: f64,
    pub min_listing_popularity: i64,
    pub ipo_subscription_days: i64,
    pub ipo_public_base: f64,
    pub ipo_clawback: Vec<(f64, f64)>,
    /// 破产重整: total assets under this share of `initial_cash` may restructure (crate::restructure)
    #[serde(default = "restructure_threshold")]
    pub restructure_threshold: f64,
}

fn restructure_threshold() -> f64 {
    0.1
}

impl GameRules {
    /// The continuous session for players: `09:00–23:00`, or `09:00 至次日 04:00` past midnight.
    pub fn session_text(&self) -> String {
        if hm(&self.trading_close) < hm(&self.trading_open) {
            format!("{} 至次日 {}", self.trading_open, self.trading_close)
        } else {
            format!("{}–{}", self.trading_open, self.trading_close)
        }
    }
}

fn midnight() -> String {
    "00:00".into()
}

#[derive(Debug, Clone, Deserialize)]
pub struct NpcConfig {
    pub market_maker_cash: f64,
    pub noise_traders: i64,
    pub noise_trader_cash: f64,
    pub tick_seconds: f64,
    pub mm_spread: f64,
    pub mm_quote_frac: f64,
    pub mm_value_noise: f64,
    pub mm_anchor_to_price: f64,
    pub mm_inventory_skew: f64,
    pub committee_sell_above: f64,
    pub committee_sell_frac: f64,
    pub noise_trade_prob: f64,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub root: PathBuf,
    /// the daily inputs directory: `ANISTOCK_INPUTS_DIR`, else data/derived/inputs (`inputs::default_path`)
    pub inputs_dir: PathBuf,
    /// Economic parameters (same shape as sim/params.toml) with game.toml's overrides applied.
    pub params: toml::Table,
    pub game: GameRules,
    /// The raw `[game]` table, for keys not modelled in `GameRules`.
    pub game_raw: toml::Table,
    /// `[api]` of game.toml (API v1: rate limits, events); empty when missing
    pub api_raw: toml::Table,
    pub npc: NpcConfig,
    /// `[market]`: the v2 NPC market (defaults when the section is absent; disabled by default)
    pub market: crate::market::MarketConfig,
    /// `[margin]`: 融资融券 (defaults when the section is absent)
    pub margin: crate::margin::MarginRules,
    /// `[futures]`: 热度期货 (defaults when the section is absent: off)
    pub futures: crate::futures::FuturesRules,
    /// `[funds]`: 指数基金 (defaults when the section is absent: off)
    pub funds: crate::funds::FundRules,
    /// `[corporate]`: company capital policy (defaults when the section is absent)
    pub corporate: crate::corporate::CorporateRules,
    pub tz: Tz,
    pub collector_db: PathBuf,
    pub game_db: PathBuf,
    /// `[backup] keep`: how many daily copies of the game database stay in `<db dir>/backups/` (default 2)
    pub backup_keep: usize,
    /// `[orders] prune_after_days`: after each close, the market makers' orders cancelled with nothing filled
    /// more than this many days ago are deleted (`store::prune`; default 3, 0 keeps them all)
    pub order_prune_days: u32,
    pub secret: Vec<u8>,
    pub invite_code: String,
    /// who may register (`[account] registration`, else env `ANISTOCK_REGISTRATION`): open, invite, closed
    pub registration: Registration,
    /// the official QQ bot's add-friend link (`ANISTOCK_QQ_BOT_URL`; 身份验证, 找回密码) and the operator's
    /// mailbox (`ANISTOCK_CONTACT_EMAIL`): shown in the web app (`/api/v1/rules`), hidden when unset
    pub qq_bot_url: Option<String>,
    pub contact_email: Option<String>,
    /// current versions of the documents a player accepts (`[account.documents]`)
    pub documents: Vec<(String, i64)>,
    /// `[account.eligibility]`: what 身份验证 and activity unlock (crate::kyc)
    pub eligibility: crate::kyc::Rules,
    /// current version of 融资融券风险揭示书 (signed before opening credit, not before trading)
    pub margin_disclosure: i64,
    /// current version of 程序化交易风险揭示书 (signed before an API key may trade, not before trading)
    pub api_disclosure: i64,
    /// current version of 热度期货风险揭示书 (signed before trading futures)
    pub futures_disclosure: i64,
    /// `[api] trading`: API keys with the `trade` scope (docs/design/api-access.md, phase 2); off until switched on.
    /// ANISTOCK_API_TRADING=1 / 0 overrides it.
    pub api_trading: bool,
    /// `[news] mode`: shadow (archive only), publish (also a game news item); ANISTOCK_NEWS_MODE overrides
    pub news_mode: String,
    pub always_open: bool,
    pub no_loops: bool,
    /// v1 economy rules (raw 7-day revenue, stepwise episode valuation, transfers to players only, no penny
    /// delisting, VCM band may round to one price): only for the difftests against the v1 Python server.
    pub economy_v1: bool,
}

#[derive(Debug)]
pub struct ConfigError(pub String);

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ConfigError {}

fn err<E: std::fmt::Display>(ctx: &str) -> impl FnOnce(E) -> ConfigError + '_ {
    move |e| ConfigError(format!("{ctx}: {e}"))
}

/// Repository root: `ANISTOCK_ROOT`, else the first ancestor of the working directory (then of this
/// crate's source directory) that contains `server/game.toml`.
pub fn find_root() -> PathBuf {
    if let Ok(r) = std::env::var("ANISTOCK_ROOT") {
        if !r.trim().is_empty() {
            return PathBuf::from(r);
        }
    }
    let mut starts = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        starts.push(cwd);
    }
    starts.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")));
    for s in starts {
        for dir in s.ancestors() {
            if dir.join("server").join("game.toml").is_file() {
                return dir.to_path_buf();
            }
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn set_dotted(table: &mut toml::Table, path: &str, value: toml::Value) -> Result<(), ConfigError> {
    let parts: Vec<&str> = path.split('.').collect();
    let (key, secs) = parts.split_last().unwrap();
    let mut t = table;
    for s in secs {
        t = t
            .get_mut(*s)
            .and_then(|v| v.as_table_mut())
            .ok_or_else(|| ConfigError(format!("override {path}: no section {s}")))?;
    }
    t.insert((*key).to_string(), value);
    Ok(())
}

impl Config {
    /// Load from the repository root found by `find_root`, with environment overrides.
    pub fn load() -> Result<Config, ConfigError> {
        Self::load_from(&find_root(), |k| std::env::var(k).ok())
    }

    /// Load with an explicit root and environment lookup (tests pass a closure).
    pub fn load_from(root: &Path, env: impl Fn(&str) -> Option<String>) -> Result<Config, ConfigError> {
        let game_toml = root.join("server").join("game.toml");
        let text = std::fs::read_to_string(&game_toml).map_err(err(&game_toml.display().to_string()))?;
        let raw: toml::Table = toml::from_str(&text).map_err(err("server/game.toml"))?;
        let base = raw
            .get("base_params")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ConfigError("game.toml: base_params missing".into()))?;
        let base_path = root.join(base);
        let ptext = std::fs::read_to_string(&base_path).map_err(err(&base_path.display().to_string()))?;
        let mut params: toml::Table = toml::from_str(&ptext).map_err(err(base))?;
        if let Some(ov) = raw.get("overrides").and_then(|v| v.as_table()) {
            for (k, v) in ov {
                set_dotted(&mut params, k, v.clone())?;
            }
        }
        // ANISTOCK_PARAMS_FILE: a TOML file of further dotted overrides, applied last (sim/replica_check.py runs one
        // side with a candidate's parameters this way)
        if let Some(path) = env("ANISTOCK_PARAMS_FILE").filter(|p| !p.trim().is_empty()) {
            let text = std::fs::read_to_string(&path).map_err(err(&path))?;
            let extra: toml::Table = toml::from_str(&text).map_err(err(&path))?;
            for (k, v) in &extra {
                set_dotted(&mut params, k, v.clone())?;
            }
        }
        let game_raw = raw
            .get("game")
            .and_then(|v| v.as_table())
            .cloned()
            .ok_or_else(|| ConfigError("game.toml: [game] missing".into()))?;
        let game: GameRules = toml::Value::Table(game_raw.clone()).try_into().map_err(err("[game]"))?;
        let npc: NpcConfig = raw
            .get("npc")
            .cloned()
            .ok_or_else(|| ConfigError("game.toml: [npc] missing".into()))?
            .try_into()
            .map_err(err("[npc]"))?;
        let market = crate::market::MarketConfig::from_table(raw.get("market")).map_err(ConfigError)?;
        let margin = crate::margin::MarginRules::from_table(raw.get("margin")).map_err(ConfigError)?;
        let futures = crate::futures::FuturesRules::from_table(raw.get("futures")).map_err(ConfigError)?;
        let funds = crate::funds::FundRules::from_table(raw.get("funds")).map_err(ConfigError)?;
        let corporate = crate::corporate::CorporateRules::from_table(raw.get("corporate")).map_err(ConfigError)?;
        let tz: Tz = game.timezone.parse().map_err(|e| ConfigError(format!("timezone: {e}")))?;

        let secret = env("ANISTOCK_SECRET").unwrap_or_default().trim().to_string();
        let invite = env("ANISTOCK_INVITE").unwrap_or_default().trim().to_string();
        for (name, v) in [("ANISTOCK_SECRET", &secret), ("ANISTOCK_INVITE", &invite)] {
            if v.starts_with('#') {
                let head: String = v.chars().take(20).collect();
                return Err(ConfigError(format!(
                    "{name} looks like a comment ({head}...): put comments on their own line in .env"
                )));
            }
        }
        let registration = env("ANISTOCK_REGISTRATION")
            .or_else(|| {
                raw.get("account").and_then(|a| a.get("registration")).and_then(|v| v.as_str()).map(str::to_string)
            })
            .map(|s| Registration::parse(s.trim()).ok_or_else(|| ConfigError(format!("registration: unknown mode {s:?} (open, invite, closed)"))))
            .transpose()?
            .unwrap_or(Registration::Invite);
        let docs_raw = raw.get("account").and_then(|a| a.get("documents")).and_then(|v| v.as_table());
        let documents = crate::config::DOCUMENTS
            .iter()
            .map(|d| (d.to_string(), docs_raw.and_then(|t| t.get(*d)).and_then(|v| v.as_integer()).unwrap_or(1)))
            .collect();
        let eligibility =
            crate::kyc::Rules::from_table(raw.get("account").and_then(|a| a.get("eligibility"))).map_err(ConfigError)?;
        let backup_keep = match raw.get("backup").and_then(|b| b.get("keep")) {
            None => 2,
            Some(v) => v
                .as_integer()
                .filter(|n| *n >= 1)
                .ok_or_else(|| ConfigError(format!("[backup] keep: expected an integer >= 1, got {v}")))?
                as usize,
        };
        let order_prune_days = match raw.get("orders").and_then(|b| b.get("prune_after_days")) {
            None => 3,
            Some(v) => v
                .as_integer()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(|| ConfigError(format!("[orders] prune_after_days: expected an integer >= 0, got {v}")))?,
        };
        let path_env = |k: &str, default: PathBuf| env(k).map(PathBuf::from).unwrap_or(default);
        Ok(Config {
            root: root.to_path_buf(),
            inputs_dir: path_env("ANISTOCK_INPUTS_DIR", root.join("data").join("derived").join("inputs")),
            params,
            npc,
            market,
            margin,
            futures,
            funds,
            corporate,
            tz,
            collector_db: path_env("ANISTOCK_DB", root.join("data").join("anistock.db")),
            game_db: path_env("ANISTOCK_GAME_DB", root.join("data").join("game.db")),
            backup_keep,
            order_prune_days,
            secret: if secret.is_empty() { b"dev-only-secret-change-me".to_vec() } else { secret.into_bytes() },
            invite_code: if invite.is_empty() { "anistock".into() } else { invite },
            registration,
            qq_bot_url: env("ANISTOCK_QQ_BOT_URL").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
            contact_email: env("ANISTOCK_CONTACT_EMAIL").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
            documents,
            eligibility,
            margin_disclosure: docs_raw.and_then(|t| t.get("margin_disclosure")).and_then(|v| v.as_integer()).unwrap_or(1),
            api_disclosure: docs_raw.and_then(|t| t.get("api_disclosure")).and_then(|v| v.as_integer()).unwrap_or(1),
            futures_disclosure: docs_raw.and_then(|t| t.get("futures_disclosure")).and_then(|v| v.as_integer()).unwrap_or(1),
            news_mode: env("ANISTOCK_NEWS_MODE")
                .or_else(|| raw.get("news").and_then(|v| v.get("mode")).and_then(|v| v.as_str()).map(str::to_string))
                .filter(|m| matches!(m.as_str(), "shadow" | "publish"))
                .unwrap_or_else(|| "shadow".into()),
            api_trading: match env("ANISTOCK_API_TRADING").as_deref() {
                Some("1") => true,
                Some("0") => false,
                _ => raw.get("api").and_then(|v| v.get("trading")).and_then(|v| v.as_bool()).unwrap_or(false),
            },
            always_open: env("ANISTOCK_ALWAYS_OPEN").as_deref() == Some("1"),
            no_loops: env("ANISTOCK_NO_LOOPS").as_deref() == Some("1"),
            // development/difftest only: the v1 economy rules (see `economy_v1`)
            economy_v1: env("ANISTOCK_ECONOMY_V1").as_deref() == Some("1"),
            api_raw: raw.get("api").and_then(|v| v.as_table()).cloned().unwrap_or_default(),
            game,
            game_raw,
        })
    }

    pub fn fees(&self) -> Fees {
        Fees { commission: self.game.commission, stamp_duty: self.game.stamp_duty }
    }

    pub fn rules(&self) -> Rules {
        Rules {
            vcm_threshold: self.game.vcm_threshold,
            vcm_window_min: self.game.vcm_window_min,
            vcm_cool_min: self.game.vcm_cool_min,
            vcm_min_tick: !self.economy_v1,
            ..Rules::default()
        }
    }

    /// A parameter by dotted path, e.g. `param("company.shares")`.
    /// A number from `[api]` by dotted path (`rate_limit.player_rps`), else `default`.
    pub fn api_f64(&self, path: &str, default: f64) -> f64 {
        let mut parts = path.split('.');
        let mut v = parts.next().and_then(|p| self.api_raw.get(p));
        for p in parts {
            v = v.and_then(|x| x.as_table()).and_then(|t| t.get(p));
        }
        match v {
            Some(toml::Value::Float(f)) => *f,
            Some(toml::Value::Integer(i)) => *i as f64,
            _ => default,
        }
    }

    pub fn param(&self, path: &str) -> Option<&toml::Value> {
        let mut parts = path.split('.');
        let mut v = self.params.get(parts.next()?)?;
        for p in parts {
            v = v.as_table()?.get(p)?;
        }
        Some(v)
    }
}

/// The documents a player accepts before trading, in the order they are shown (docs/design/account.md §7):
/// 用户协议, 隐私政策 (at registration), 风险揭示书 (signed in the account-opening flow).
pub const DOCUMENTS: [&str; 3] = ["terms", "privacy", "disclosure"];

/// Who may register (docs/design/account.md §3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Registration {
    Open,
    /// the club invite code is needed (`ANISTOCK_INVITE`)
    Invite,
    Closed,
}

impl Registration {
    pub fn parse(s: &str) -> Option<Registration> {
        match s {
            "open" => Some(Registration::Open),
            "invite" => Some(Registration::Invite),
            "closed" => Some(Registration::Closed),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Registration::Open => "open",
            Registration::Invite => "invite",
            Registration::Closed => "closed",
        }
    }
}

/// Trading phase, like v1 `app.phase()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// 集合竞价: limit orders rest without matching.
    Auction,
    Continuous,
    Closed,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Auction => "auction",
            Phase::Continuous => "continuous",
            Phase::Closed => "closed",
        }
    }
}

/// Wall clock in game time. Tests and replays pin it with `freeze`; clones share the frozen time.
#[derive(Clone)]
pub struct Clock {
    pub tz: Tz,
    /// time of day the trading day changes (`today`)
    rollover: chrono::Duration,
    frozen: Arc<Mutex<Option<DateTime<Tz>>>>,
}

impl Clock {
    pub fn new(tz: Tz) -> Clock {
        Clock { tz, rollover: chrono::Duration::zero(), frozen: Arc::new(Mutex::new(None)) }
    }

    /// The trading day changes at `at` (`HH:MM`) instead of midnight (`GameRules::day_rollover`).
    pub fn with_rollover(mut self, at: &str) -> Clock {
        self.rollover = hm(at) - NaiveTime::MIN;
        self
    }

    /// A clock frozen at an ISO timestamp (any offset; converted to `tz`).
    pub fn fixed(tz: Tz, iso: &str) -> Clock {
        let c = Clock::new(tz);
        let dt = DateTime::parse_from_rfc3339(iso).expect("fixed clock: bad timestamp");
        c.freeze(Some(dt.with_timezone(&tz)));
        c
    }

    pub fn now(&self) -> DateTime<Tz> {
        if let Some(t) = *self.frozen.lock().unwrap() {
            return t;
        }
        Utc::now().with_timezone(&self.tz)
    }

    pub fn freeze(&self, when: Option<DateTime<Tz>>) {
        *self.frozen.lock().unwrap() = when;
    }

    /// Advance a frozen clock (no-op when running).
    pub fn advance(&self, d: chrono::Duration) {
        let mut f = self.frozen.lock().unwrap();
        if let Some(t) = *f {
            *f = Some(t + d);
        }
    }

    /// The trading day, `YYYY-MM-DD`: the date of (now - rollover), so with a 04:00 rollover 01:30 on the
    /// 6th is still the 5th's session. Like v1 `Clock.today()` when the rollover is midnight.
    pub fn today(&self) -> String {
        (self.now().naive_local() - self.rollover).date().format("%Y-%m-%d").to_string()
    }

    /// `2026-11-05T10:00:00+08:00`, byte-identical to Python's `isoformat(timespec="seconds")`.
    pub fn ts(&self) -> String {
        format_ts(&self.now())
    }

    pub fn phase(&self, game: &GameRules, always_open: bool) -> Phase {
        if always_open {
            return Phase::Continuous;
        }
        let t = self.now().time();
        if within(t, &game.auction_start, &game.trading_open) {
            Phase::Auction
        } else if within(t, &game.trading_open, &game.trading_close) {
            Phase::Continuous
        } else {
            Phase::Closed
        }
    }

    /// Like `Clock.trading`: between trading_open and trading_close (past midnight when close < open).
    pub fn trading(&self, game: &GameRules) -> bool {
        within(self.now().time(), &game.trading_open, &game.trading_close)
    }
}

/// `from <= t < to` by time of day; a window with `to` before `from` wraps past midnight.
fn within(t: NaiveTime, from: &str, to: &str) -> bool {
    let (a, b) = (hm(from), hm(to));
    if a <= b {
        a <= t && t < b
    } else {
        t >= a || t < b
    }
}

pub fn hm(s: &str) -> NaiveTime {
    let (h, m) = s.split_once(':').expect("HH:MM");
    NaiveTime::from_hms_opt(h.trim().parse().unwrap(), m.trim().parse().unwrap(), 0).unwrap()
}

/// Next time of day `at` strictly after `now` (v1 `next_daily_step`).
pub fn next_daily_step(now: &DateTime<Tz>, at: &str) -> DateTime<Tz> {
    let t = hm(at);
    let tz = now.timezone();
    let mk = |d: chrono::NaiveDate| tz.from_local_datetime(&d.and_time(t)).earliest().unwrap();
    let candidate = mk(now.date_naive());
    if candidate > *now {
        candidate
    } else {
        mk(now.date_naive() + chrono::Duration::days(1))
    }
}

/// The day before `day` (`YYYY-MM-DD`).
pub fn prev_day(day: &str) -> String {
    let d = chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").expect("bad day");
    (d - chrono::Duration::days(1)).format("%Y-%m-%d").to_string()
}

pub fn format_ts<T: TimeZone>(dt: &DateTime<T>) -> String
where
    T::Offset: std::fmt::Display,
{
    dt.format("%Y-%m-%dT%H:%M:%S%:z").to_string()
}

/// `datetime.fromisoformat(ts) + timedelta(minutes=m)` then `.isoformat(timespec="seconds")`:
/// keeps the offset of the input (or none, for a naive timestamp).
pub fn ts_add_minutes(ts: &str, minutes: i64) -> String {
    let d = chrono::Duration::minutes(minutes);
    if let Ok(dt) = DateTime::parse_from_rfc3339(ts) {
        return format_ts(&(dt + d));
    }
    for f in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M"] {
        if let Ok(n) = chrono::NaiveDateTime::parse_from_str(ts, f) {
            return (n + d).format("%Y-%m-%dT%H:%M:%S").to_string();
        }
    }
    for f in ["%Y-%m-%dT%H:%M:%S%.f%:z", "%Y-%m-%d %H:%M:%S%.f%:z", "%Y-%m-%dT%H:%M%:z"] {
        if let Ok(dt) = DateTime::parse_from_str(ts, f) {
            return format_ts(&(dt + d));
        }
    }
    panic!("unparseable timestamp {ts:?}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ts_format_matches_python() {
        assert_eq!(ts_add_minutes("2026-11-05T10:00:00+08:00", -5), "2026-11-05T09:55:00+08:00");
        assert_eq!(ts_add_minutes("2026-11-05T23:58:30+08:00", 5), "2026-11-06T00:03:30+08:00");
        assert_eq!(ts_add_minutes("2026-11-05T10:00:00", 5), "2026-11-05T10:05:00");
        assert_eq!(ts_add_minutes("2026-11-05T10:00:00Z", 5), "2026-11-05T10:05:00+00:00");
        let c = Clock::fixed(chrono_tz::Asia::Shanghai, "2026-11-05T02:00:00.700Z");
        assert_eq!(c.ts(), "2026-11-05T10:00:00+08:00");
        assert_eq!(c.today(), "2026-11-05");
        assert_eq!(prev_day("2026-03-01"), "2026-02-28");
    }

    #[test]
    fn loads_repo_config() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
        let cfg = Config::load_from(&root, |k| (k == "ANISTOCK_GAME_DB").then(|| "/x/g.db".to_string())).unwrap();
        assert_eq!(cfg.game_db, PathBuf::from("/x/g.db"));
        assert_eq!(cfg.param("company.shares").and_then(|v| v.as_integer()), Some(10000));
        assert_eq!(cfg.game.commission, 0.00025);
        assert_eq!(cfg.tz, chrono_tz::Asia::Shanghai);
        assert!(Config::load_from(&root, |k| (k == "ANISTOCK_SECRET").then(|| "# x".to_string())).is_err());
    }
}
