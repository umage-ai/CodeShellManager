//! Usage tools.
//!
//! - `usage_stats`: how many sessions each command started and how long they ran (WPF Settings →
//!   Usage). Counted locally in the index (`usage_stats` table) when a session's process starts
//!   and ends.
//! - `usage_session`, `usage_context`, `usage_summary`: Claude Code token and cost analytics from
//!   Claude's own transcripts (a port of ContextCost), read by `crate::usage_tail` into the
//!   index. Costs are **API-equivalent** (what the tokens would cost at API list prices), not
//!   what a subscription bills. Numbers only; nothing leaves the machine.
//! - The Claude numbers belong to the built-in **Claude usage** add-on (`crate::addons::CLAUDE_USAGE_ID`,
//!   off by default). While it is off, `usage_session`, `usage_summary` and `usage_report` are
//!   refused (they stay listed, so a caller learns why), `usage_context` answers the context fill
//!   from the reader's light tail without cost, and `session_subagents` lists subagents without
//!   cost. `usage_forget_history` deletes the imported history either way.

use std::collections::HashMap;
use std::sync::Arc;

use jiff::Span;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use csm_core::claude_usage::{self as cu, ContextFill, format_tokens, format_usd, summarize_session};
use csm_core::usage_report as ur;
use csm_index::ClaudeGroupBy;
use csm_services::claude_usage::PriceTable;

use crate::engine::{Ctx, Reply};
use crate::tool::{Effects, ToolError, ToolOutput, ToolSpec, Toolset, empty_schema, parse_params, schema_of};

pub(super) fn specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            id: "usage_stats",
            title: "Usage stats",
            summary: "Per command (claude, pwsh, …): how many sessions started, their total running time in seconds, and the last day (UTC) it was used. Counted on this machine only.",
            toolset: Toolset::App,
            effects: Effects::READ_ONLY,
            input_schema: empty_schema,
            run: usage_stats,
        },
        ToolSpec {
            id: "usage_session",
            title: "Claude usage of a session",
            summary: "A Claude session's context fill (last main-thread request vs the model's window), API-equivalent cost and tokens (total and today), cache hit ratio, the last cache miss with the idle gap before it, compactions, and subagent cost. Read from Claude's transcripts; numbers only. Needs the built-in Claude usage add-on (off by default).",
            toolset: Toolset::App,
            effects: Effects::READ_ONLY,
            input_schema: schema_of::<SessionParams>,
            run: usage_session,
        },
        ToolSpec {
            id: "session_subagents",
            title: "Subagents of a Claude session",
            summary: "The subagents a Claude session has started (Task/Agent calls and dynamic-workflow agents): label, type, model, state (running, idle after 5 minutes without output, done), workflow run and phase, tokens and API-equivalent cost, plus workflow runs with per-phase done/total. Read from Claude Code's own transcript folder (an undocumented layout, parsed leniently); numbers and the agents' short descriptions only.",
            toolset: Toolset::App,
            effects: Effects::READ_ONLY,
            input_schema: schema_of::<SessionParams>,
            run: session_subagents,
        },
        ToolSpec {
            id: "usage_context",
            title: "Claude context fill",
            summary: "For every live Claude session: how full its context is (tokens, window, ratio, ok/warn/critical near auto-compact) and its API-equivalent cost so far. With the Claude usage add-on off: the context fill only, cost null.",
            toolset: Toolset::App,
            effects: Effects::READ_ONLY,
            input_schema: empty_schema,
            run: usage_context,
        },
        ToolSpec {
            id: "usage_summary",
            title: "Claude cost summary",
            summary: "API-equivalent cost and tokens of Claude sessions between from and to (today, week, month, all, or a YYYY-MM-DD local date; default the last 7 days), grouped by project, session or model. Unpriced models are listed, never counted as $0. Needs the built-in Claude usage add-on (off by default).",
            toolset: Toolset::App,
            effects: Effects::READ_ONLY,
            input_schema: schema_of::<SummaryParams>,
            run: usage_summary,
        },
        ToolSpec {
            id: "usage_report",
            title: "Claude usage report",
            summary: "Claude Code's tokens and API-equivalent cost between from and to (today, 7d, 30d, all, or YYYY-MM-DD local dates; default 7d), from every transcript on this machine: totals, one row per local day, and groups (session, project, model or day), each split into input, output, cache writes (5m and 1h) and cache reads, with cost per token class, cache hit rate, cache savings, write premium, cache-miss cost and cache-miss events. Filter by session, model or project to drill down. Numbers only. Needs the built-in Claude usage add-on (off by default); past transcripts are read only with ClaudeUsageHistory on and never under --clean.",
            toolset: Toolset::App,
            effects: Effects::READ_ONLY,
            input_schema: schema_of::<ReportParams>,
            run: usage_report,
        },
        ToolSpec {
            id: "usage_forget_history",
            title: "Forget imported Claude history",
            summary: "Delete the Claude usage imported from past transcripts that no CSM session ran (the history import). What the sessions CSM ran recorded stays. Refused while \"Read past Claude history\" (setting ClaudeUsageHistory) is on, since it would be read again.",
            toolset: Toolset::App,
            effects: Effects::MUTATES_STATE.union(Effects::MAY_DISCARD_DATA),
            input_schema: empty_schema,
            run: usage_forget_history,
        },
    ]
}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
struct ReportParams {
    /// Start: `today`, `7d` (or `week`: today and the 6 days before), `30d` (or `month`), `all`,
    /// or a local date `YYYY-MM-DD`. Default `7d`.
    #[serde(default)]
    from: Option<String>,
    /// End (inclusive): `today` or a local date `YYYY-MM-DD`. Default: now.
    #[serde(default)]
    to: Option<String>,
    /// `session` (default), `project`, `model` or `day`.
    #[serde(default)]
    group_by: Option<ur::GroupBy>,
    /// Only this session: a group key from a `group_by: session` report (a CSM session id, or
    /// Claude's conversation id for a conversation CSM didn't run).
    #[serde(default)]
    session: Option<String>,
    /// Only this model: a group key from a `group_by: model` report (the price entry, or the
    /// model id when unpriced).
    #[serde(default)]
    model: Option<String>,
    /// Only this project: a group key from a `group_by: project` report.
    #[serde(default)]
    project: Option<String>,
}

/// How the report's cache numbers are defined (sent with every report).
const REPORT_DEFINITIONS: &str = "cache_hit_rate = cache_read / (input + cache_read + cache writes). cache_savings = cache_read x (input rate - cache-read rate). cache_write_premium = 5m writes x (5m rate - input rate) + 1h writes x (1h rate - input rate). cache_miss_cost = input x (input rate - cache-read rate) + writes x (write rate - cache-read rate): what the tokens not read from the cache cost above cache reads. A cache-miss event is a request after the first of its stream with more than 20,000 tokens written and fewer read than half the previous request's prompt; its impact is its writes x (write rate - cache-read rate). As ContextCost computes them.";

fn usage_report(ctx: &mut Ctx<'_>, params: Value) -> Reply {
    let p: ReportParams = parse_params(params)?;
    require_on(ctx)?;
    let ix = index_of(ctx)?;
    let today = today();
    let first = start_day(p.from.as_deref().unwrap_or("7d"), today)?;
    let last = match &p.to {
        Some(w) => Some(end_day(w, today)?),
        None => None,
    };
    if let (Some(f), Some(l)) = (first, last)
        && l < f
    {
        return Err(ToolError::InvalidParams("`to` is before `from`".into()));
    }
    let from_ms = first.map(local_midnight);
    let to_ms = last.map(|l| local_midnight(l.tomorrow().unwrap_or(l)));
    let group_by = p.group_by.unwrap_or_default();
    let filter = ur::Filter { session: p.session.filter(|s| !s.is_empty()), model: p.model.filter(|s| !s.is_empty()), project: p.project };
    let table: Arc<PriceTable> =
        ctx.state.rt.usage.as_ref().and_then(|u| u.table.get().cloned()).unwrap_or_else(|| Arc::new(PriceTable::embedded()));
    let prices = price_source(ctx);
    let price_version = table.version.clone();
    let following = ctx.state.rt.usage.is_some();
    let history = ctx.state.rt.usage.as_ref().and_then(|u| u.subagents.try_lock().ok().map(|s| s.history));
    let history_on = ctx.state.rt.usage.as_ref().is_some_and(|u| u.mode.history);
    let history_allowed = crate::usage_tail::history_allowed(&ctx.state.options);
    let names: HashMap<String, String> = ctx.state.app.sessions.iter().map(|s| (s.id.clone(), display_name(s))).collect();
    let reply = ctx.park().ok_or_else(|| ToolError::Failed("this tool cannot run outside a call".into()))?;
    ix.call(
        move |db| {
            // "all" starts at the first stored request's day.
            let first = match first {
                Some(f) => f,
                None => db.claude_first_ts()?.map_or(today, |t| jiff::Timestamp::from_millisecond(t).map_or(today, |ts| ts.to_zoned_datetime(TimeZone::system()).date())),
            };
            let lookback = from_ms.map_or(i64::MIN, |f| f.saturating_sub(ur::LOOKBACK_MS));
            let rows = db.claude_report_rows(lookback, to_ms.unwrap_or(i64::MAX))?;
            let query = ur::ReportQuery { from_ms, to_ms, days: local_days(first, last.unwrap_or(today).max(first)), group_by, filter };
            Ok(ur::build(&rows, &query, &|r| table.rate_card(&r.model, &r.tokens, r.fast)))
        },
        move |r| {
            reply.send(match r {
                Ok(mut rep) => {
                    for row in &mut rep.rows {
                        row.label = report_label(group_by, row, &names);
                    }
                    let t = &rep.total;
                    let hit = t.cache_hit_rate.map_or_else(|| "–".to_owned(), |h| format!("{:.0}%", h * 100.0));
                    let unpriced = if t.unpriced_requests > 0 { format!(" (+{} unpriced requests)", t.unpriced_requests) } else { String::new() };
                    let msg = format!(
                        "{}{unpriced} API-equivalent, {} tokens in {} requests across {} sessions; cache hit rate {hit}, cache-miss cost {}.",
                        format_usd(t.cost_usd),
                        format_tokens(t.tokens.total()),
                        t.requests,
                        rep.sessions,
                        format_usd(t.cache_miss_cost_usd)
                    );
                    let mut data = serde_json::to_value(&rep).unwrap_or(Value::Null);
                    data["following"] = json!(following);
                    data["history"] = json!(history);
                    data["history_on"] = json!(history_on);
                    data["history_allowed"] = json!(history_allowed);
                    data["prices"] = prices;
                    data["price_version"] = json!(price_version);
                    data["definitions"] = json!(REPORT_DEFINITIONS);
                    data["note"] = json!(API_NOTE);
                    Ok(ToolOutput::new(msg, data))
                }
                Err(e) => Err(ToolError::Failed(e.to_string())),
            });
        },
    );
    Ok(ToolOutput::message(""))
}

/// What a report row is called: a session by its CSM name (else its project and the start of
/// Claude's conversation id), a project or model by its key.
fn report_label(by: ur::GroupBy, row: &ur::GroupRow, names: &HashMap<String, String>) -> String {
    match by {
        ur::GroupBy::Session => {
            if let Some(n) = row.csm_session.as_ref().and_then(|s| names.get(s)) {
                return n.clone();
            }
            let short: String = row.claude_sids.first().unwrap_or(&row.key).chars().take(8).collect();
            match row.projects.first().filter(|p| !p.is_empty()) {
                Some(p) => format!("{p} · {short}"),
                None if row.csm_session.is_some() => format!("closed session · {short}"),
                None => short,
            }
        }
        _ if row.key.is_empty() => "(unknown)".to_owned(),
        _ => row.key.clone(),
    }
}

fn usage_stats(ctx: &mut Ctx<'_>, _p: Value) -> Reply {
    let ix = ctx.state.rt.index.clone().ok_or_else(|| ToolError::Refused("usage stats are not kept in this run (there is no index).".into()))?;
    let reply = ctx.park().ok_or_else(|| ToolError::Failed("this tool cannot run outside a call".into()))?;
    ix.call(
        |db| db.usage_stats(),
        move |r| {
            reply.send(match r {
                Ok(rows) => {
                    let sessions: i64 = rows.iter().map(|r| r.sessions).sum();
                    let msg = match rows.len() {
                        0 => "No sessions counted yet.".to_string(),
                        n => format!("{sessions} sessions across {n} commands."),
                    };
                    Ok(ToolOutput::new(msg, json!({"commands": rows})))
                }
                Err(e) => Err(ToolError::Failed(e.to_string())),
            });
        },
    );
    Ok(ToolOutput::message(""))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SessionParams {
    session_id: String,
}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
struct SummaryParams {
    /// Start: `today`, `week` (the last 7 days), `month` (the last 30 days), `all`, or a local
    /// date `YYYY-MM-DD`. Default `week`.
    #[serde(default)]
    from: Option<String>,
    /// End (inclusive): `today` or a local date `YYYY-MM-DD`. Default: now.
    #[serde(default)]
    to: Option<String>,
    /// `project` (default), `session` or `model`.
    #[serde(default)]
    group_by: Option<GroupBy>,
}

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum GroupBy {
    Project,
    Session,
    Model,
}

const API_NOTE: &str = "API-equivalent: what these tokens would cost at Anthropic API list prices, not what a subscription bills.";

/// Refuses while the built-in Claude usage add-on is off.
fn require_on(ctx: &Ctx<'_>) -> Result<(), ToolError> {
    if crate::addons::claude_usage_on(&ctx.state.app.settings) {
        Ok(())
    } else {
        Err(ToolError::Refused(crate::addons::CLAUDE_USAGE_OFF.into()))
    }
}

fn index_of(ctx: &Ctx<'_>) -> Result<csm_index::Index, ToolError> {
    ctx.state.rt.index.clone().ok_or_else(|| ToolError::Refused("Claude usage is not kept in this run (there is no index).".into()))
}

fn price_source(ctx: &Ctx<'_>) -> Value {
    match ctx.state.rt.usage.as_ref().and_then(|u| u.prices.get()) {
        Some(p) => json!(p),
        None => json!({"status": "not following transcripts in this run"}),
    }
}

fn display_name(s: &csm_core::models::ShellSession) -> String {
    if s.name.trim().is_empty() { s.default_display_name() } else { s.name.clone() }
}

/// Local midnight of `day` (the day's first instant, so a DST gap at midnight is handled), as
/// epoch ms. Falls back to UTC midnight if the system time zone can't place it.
fn local_midnight(day: Date) -> i64 {
    day.to_zoned_datetime(TimeZone::system()).or_else(|_| day.to_zoned_datetime(TimeZone::UTC)).map_or(0, |z| z.timestamp().as_millisecond())
}

fn today() -> Date {
    jiff::ZonedDateTime::now().date()
}

/// A YYYY-MM-DD date, strictly.
fn parse_day(s: &str) -> Option<Date> {
    (s.len() == 10).then(|| s.parse::<Date>().ok()).flatten()
}

fn days_before(day: Date, n: i64) -> Date {
    day.checked_sub(Span::new().days(n)).unwrap_or(day)
}

/// The start of a period word or date (pure apart from the local time zone).
fn period_start(word: &str, today: Date) -> Result<i64, ToolError> {
    Ok(start_day(word, today)?.map_or(i64::MIN, local_midnight))
}

/// The first local day of a period word or date; `None` for `all`.
fn start_day(word: &str, today: Date) -> Result<Option<Date>, ToolError> {
    Ok(Some(match word.trim().to_ascii_lowercase().as_str() {
        "today" => today,
        "week" | "7d" => days_before(today, 6),
        "month" | "30d" => days_before(today, 29),
        "all" => return Ok(None),
        other => parse_day(other).ok_or_else(|| ToolError::InvalidParams(format!("`{word}` is not today, 7d, 30d, all or a YYYY-MM-DD date")))?,
    }))
}

/// The last local day of a period (inclusive).
fn end_day(word: &str, today: Date) -> Result<Date, ToolError> {
    match word.trim().to_ascii_lowercase().as_str() {
        "today" | "now" => Ok(today),
        other => parse_day(other).ok_or_else(|| ToolError::InvalidParams(format!("`{word}` is not today or a YYYY-MM-DD date"))),
    }
}

/// The (exclusive) end of a period: the end of that local day.
fn period_end(word: &str, today: Date) -> Result<i64, ToolError> {
    let day = end_day(word, today)?;
    Ok(local_midnight(day.tomorrow().unwrap_or(day)))
}

/// The local days `first..=last` with the instant each starts (at most ten years of them).
fn local_days(first: Date, last: Date) -> Vec<ur::Day> {
    let mut out = Vec::new();
    let mut d = first;
    while d <= last && out.len() < 3660 {
        out.push(ur::Day { day: d.to_string(), start_ms: local_midnight(d) });
        match d.tomorrow() {
            Ok(n) => d = n,
            Err(_) => break,
        }
    }
    out
}

fn fill_json(c: &ContextFill) -> Value {
    json!({
        "fill_tokens": c.fill_tokens,
        "window_tokens": c.window_tokens,
        "ratio": c.ratio,
        "level": c.level,
        "model": c.model,
        "at_ms": c.at_ms,
        "warn_ratio": cu::WARN_RATIO,
        "critical_ratio": cu::CRITICAL_RATIO,
    })
}

fn usage_session(ctx: &mut Ctx<'_>, params: Value) -> Reply {
    let p: SessionParams = parse_params(params)?;
    require_on(ctx)?;
    let i = super::find(ctx.state, &p.session_id)?;
    let s = ctx.state.app.sessions.get(i).cloned().ok_or_else(|| ToolError::NotFound("gone".into()))?;
    if !crate::launch::is_claude_command(&s.command) {
        return Err(ToolError::Refused(format!("{} is not a Claude session; usage is read from Claude's transcripts.", display_name(&s))));
    }
    if s.kind != csm_core::models::SessionKind::Local {
        return Err(ToolError::Refused(format!(
            "{} runs Claude over {}: only local Claude sessions' transcripts are read on this machine.",
            display_name(&s),
            if s.kind == csm_core::models::SessionKind::Wsl { "WSL" } else { "SSH" }
        )));
    }
    let ix = index_of(ctx)?;
    let prices = price_source(ctx);
    let following = ctx.state.rt.usage.is_some();
    let day_start = local_midnight(today());
    let reply = ctx.park().ok_or_else(|| ToolError::Failed("this tool cannot run outside a call".into()))?;
    let id = p.session_id.clone();
    ix.call(
        move |db| Ok((db.claude_requests_for(&id)?, db.claude_compactions_for(&id)?, db.claude_quality_for(&id)?)),
        move |r| {
            reply.send(match r {
                Ok((reqs, comps, quality)) => {
                    let u = summarize_session(&reqs, &comps, day_start, &s.args);
                    let name = display_name(&s);
                    let message = match &u.context {
                        None if !following => "Claude transcripts are not followed in this run.".to_string(),
                        None => format!("No Claude requests recorded for {name} yet."),
                        Some(c) => format!(
                            "{name}: context {} of {} ({:.0}%); {} API-equivalent ({} today).",
                            format_tokens(c.fill_tokens),
                            format_tokens(c.window_tokens),
                            c.ratio * 100.0,
                            format_usd(u.total.cost_usd),
                            format_usd(u.today.cost_usd)
                        ),
                    };
                    let mut data = serde_json::to_value(&u).unwrap_or(Value::Null);
                    if let Some(c) = &u.context {
                        data["context"] = fill_json(c);
                    }
                    data["session_id"] = json!(s.id);
                    data["claude_session_id"] = json!(s.claude_session_id);
                    data["following"] = json!(following);
                    data["data_quality"] = json!(quality);
                    data["prices"] = prices;
                    data["note"] = json!(API_NOTE);
                    Ok(ToolOutput::new(message, data))
                }
                Err(e) => Err(ToolError::Failed(e.to_string())),
            });
        },
    );
    Ok(ToolOutput::message(""))
}

fn usage_context(ctx: &mut Ctx<'_>, params: Value) -> Reply {
    if params.as_object().is_some_and(|o| !o.is_empty()) {
        return Err(ToolError::InvalidParams("this tool takes no params".into()));
    }
    let live: Vec<(String, String, String)> = ctx
        .state
        .app
        .sessions
        .iter()
        .filter(|s| crate::launch::is_claude_command(&s.command) && ctx.state.rt.sessions.contains_key(&s.id))
        .map(|s| (s.id.clone(), display_name(s), s.args.clone()))
        .collect();
    if !crate::addons::claude_usage_on(&ctx.state.app.settings) {
        // The add-on is off: the context fill from the reader's light tail, and no cost.
        let sessions: Vec<Value> = live
            .iter()
            .map(|(id, name, args)| {
                let fill = ctx.state.rt.live_context.get(id).and_then(|c| {
                    let last = c.last_main.as_ref()?;
                    let window = cu::context_window(&last.model, args, c.largest_main_prompt);
                    Some(ContextFill::new(last.tokens.prompt(), window, last.model.clone(), last.ts_ms))
                });
                json!({"session_id": id, "name": name, "context": fill.as_ref().map(fill_json), "requests": null, "cost_usd": null, "unpriced_requests": null})
            })
            .collect();
        let with = sessions.iter().filter(|s| !s["context"].is_null()).count();
        let msg = format!("{} live Claude sessions, {with} with a context fill (Claude usage is off: no cost).", sessions.len());
        return Ok(ToolOutput::new(msg, json!({"sessions": sessions, "usage": false})));
    }
    let ix = index_of(ctx)?;
    let reply = ctx.park().ok_or_else(|| ToolError::Failed("this tool cannot run outside a call".into()))?;
    let ids: Vec<String> = live.iter().map(|(id, ..)| id.clone()).collect();
    ix.call(
        move |db| db.claude_live(&ids),
        move |r| {
            reply.send(match r {
                Ok(rows) => {
                    let by: HashMap<&str, &csm_index::ClaudeLive> = rows.iter().map(|r| (r.csm_session.as_str(), r)).collect();
                    let sessions: Vec<Value> = live
                        .iter()
                        .map(|(id, name, args)| {
                            let row = by.get(id.as_str());
                            let fill = row.and_then(|r| {
                                let last = r.last_main.as_ref()?;
                                let window = cu::context_window(&last.model, args, r.largest_main_prompt);
                                Some(ContextFill::new(last.tokens.prompt(), window, last.model.clone(), last.ts_ms))
                            });
                            json!({
                                "session_id": id,
                                "name": name,
                                "context": fill.as_ref().map(fill_json),
                                "requests": row.map_or(0, |r| r.requests),
                                "cost_usd": row.map_or(0.0, |r| r.cost_usd),
                                "unpriced_requests": row.map_or(0, |r| r.unpriced_requests),
                            })
                        })
                        .collect();
                    let with = sessions.iter().filter(|s| !s["context"].is_null()).count();
                    let msg = format!("{} live Claude sessions, {with} with usage recorded.", sessions.len());
                    Ok(ToolOutput::new(msg, json!({"sessions": sessions, "note": API_NOTE})))
                }
                Err(e) => Err(ToolError::Failed(e.to_string())),
            });
        },
    );
    Ok(ToolOutput::message(""))
}

fn usage_summary(ctx: &mut Ctx<'_>, params: Value) -> Reply {
    let p: SummaryParams = parse_params(params)?;
    require_on(ctx)?;
    let ix = index_of(ctx)?;
    let today = today();
    let from = period_start(p.from.as_deref().unwrap_or("week"), today)?;
    let to = match &p.to {
        Some(w) => period_end(w, today)?,
        None => i64::MAX,
    };
    if to <= from {
        return Err(ToolError::InvalidParams("`to` is before `from`".into()));
    }
    let by = p.group_by.unwrap_or(GroupBy::Project);
    let names: HashMap<String, String> = ctx.state.app.sessions.iter().map(|s| (s.id.clone(), display_name(s))).collect();
    let reply = ctx.park().ok_or_else(|| ToolError::Failed("this tool cannot run outside a call".into()))?;
    let (group, by_id) = match by {
        GroupBy::Project => (ClaudeGroupBy::Project, "project"),
        GroupBy::Session => (ClaudeGroupBy::Session, "session"),
        GroupBy::Model => (ClaudeGroupBy::Model, "model"),
    };
    ix.call(
        move |db| db.claude_summary(from, to, group),
        move |r| {
            reply.send(match r {
                Ok(rows) => {
                    let mut total = cu::Totals::default();
                    let list: Vec<Value> = rows
                        .iter()
                        .map(|r| {
                            total.requests += r.requests;
                            total.tokens.add(&r.tokens);
                            total.cost_usd += r.cost_usd;
                            total.unpriced_requests += r.unpriced_requests;
                            for m in &r.unpriced_models {
                                if !total.unpriced_models.contains(m) {
                                    total.unpriced_models.push(m.clone());
                                }
                            }
                            let label = match by {
                                GroupBy::Session => names.get(&r.key).cloned().unwrap_or_else(|| format!("closed session {}", r.key)),
                                _ if r.key.is_empty() => "(unknown)".to_owned(),
                                _ => r.key.clone(),
                            };
                            json!({
                                "key": r.key, "label": label, "requests": r.requests, "tokens": r.tokens, "cost_usd": r.cost_usd,
                                "unpriced_requests": r.unpriced_requests, "unpriced_models": r.unpriced_models,
                            })
                        })
                        .collect();
                    let msg = format!("{} API-equivalent across {} {by_id}s ({} requests).", format_usd(total.cost_usd), list.len(), total.requests);
                    Ok(ToolOutput::new(
                        msg,
                        json!({
                            "from_ms": (from != i64::MIN).then_some(from),
                            "to_ms": (to != i64::MAX).then_some(to),
                            "group_by": by_id,
                            "rows": list,
                            "total": total,
                            "note": API_NOTE,
                        }),
                    ))
                }
                Err(e) => Err(ToolError::Failed(e.to_string())),
            });
        },
    );
    Ok(ToolOutput::message(""))
}

fn session_subagents(ctx: &mut Ctx<'_>, params: Value) -> Reply {
    let p: SessionParams = parse_params(params)?;
    let i = super::find(ctx.state, &p.session_id)?;
    let s = ctx.state.app.sessions.get(i).ok_or_else(|| ToolError::NotFound("gone".into()))?;
    let name = display_name(s);
    let following = ctx.state.rt.usage.is_some();
    let report = ctx.state.rt.subagents.get(&p.session_id).map(|r| (**r).clone()).unwrap_or_default();
    let usage = crate::addons::claude_usage_on(&ctx.state.app.settings);
    let message = if !following {
        "Claude transcripts are not followed in this run.".to_string()
    } else if report.total() == 0 {
        format!("{name} has no subagents.")
    } else {
        let cost = if usage { format!("{} API-equivalent", format_usd(report.total_cost_usd)) } else { "cost not counted (Claude usage is off)".to_owned() };
        format!("{name}: {} subagents ({} running, {} idle, {} done); {cost}.", report.total(), report.running, report.stale, report.done)
    };
    let mut data = serde_json::to_value(&report).unwrap_or(Value::Null);
    data["session_id"] = json!(p.session_id);
    data["following"] = json!(following);
    data["usage"] = json!(usage);
    data["note"] = json!(API_NOTE);
    Ok(ToolOutput::new(message, data))
}

/// Deletes the history imported from transcripts CSM didn't run (the sessions CSM ran stay).
/// Refused while the history is being read, which would read it all again.
fn usage_forget_history(ctx: &mut Ctx<'_>, _params: Value) -> Reply {
    if ctx.state.rt.usage.as_ref().is_some_and(|u| u.mode.history) {
        return Err(ToolError::Refused("\"Read past Claude history\" is on, so it would be read again: turn it off first (Settings › Usage)".into()));
    }
    let ix = index_of(ctx)?;
    let reply = ctx.park().ok_or_else(|| ToolError::Failed("this tool cannot run outside a call".into()))?;
    ix.call(
        |db| db.claude_forget_history(),
        move |r| {
            reply.send(match r {
                Ok(n) => Ok(ToolOutput::new(format!("Forgot {n} imported requests from past Claude history."), json!({"requests": n}))),
                Err(e) => Err(ToolError::Failed(e.to_string())),
            });
        },
    );
    // Queued after the delete: the reader's positions are dropped and loaded again from the index.
    if let Some(u) = ctx.state.rt.usage.as_ref() {
        u.forget();
    }
    Ok(ToolOutput::message(""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn periods() {
        let d = jiff::civil::date(2026, 11, 20);
        let start = |w: &str| period_start(w, d).unwrap();
        assert_eq!(start("today"), local_midnight(d));
        assert_eq!(start("WEEK"), local_midnight(jiff::civil::date(2026, 11, 14)));
        assert_eq!(start("month"), local_midnight(jiff::civil::date(2026, 10, 22)));
        assert_eq!(start("all"), i64::MIN);
        assert_eq!(start("2026-01-02"), local_midnight(jiff::civil::date(2026, 1, 2)));
        assert!(period_start("yesterday-ish", d).is_err());
        assert!(period_start("2026-1-2", d).is_err());
        assert!(period_start("2026-02-30", d).is_err());
        assert_eq!(period_end("today", d).unwrap(), local_midnight(jiff::civil::date(2026, 11, 21)));
        assert!(period_end("week", d).is_err());
        assert!(local_midnight(d) < local_midnight(d.tomorrow().unwrap()));
    }
}
