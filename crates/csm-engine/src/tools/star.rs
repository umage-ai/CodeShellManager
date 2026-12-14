//! The one-time "Star CodeShellManager on GitHub" card (`star_nudge_answer`; the rules are
//! `csm_core::star_nudge`). The engine counts the days the app is used, on every wake-up, and the
//! snapshot's `star_nudge` asks the UI to show the card once enough have passed. Only runs that
//! save state count or show it, so `--clean`, the demo and tests never do. Nothing is sent
//! anywhere: Star only opens the repository page in the browser, through `open_url`'s opener.

use csm_core::star_nudge::{self, Answer};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::engine::{Ctx, Reply};
use crate::tool::{Caller, Effects, ToolError, ToolOutput, ToolSpec, Toolset, parse_params, schema_of};

pub(super) fn specs() -> Vec<ToolSpec> {
    vec![ToolSpec {
        id: "star_nudge_answer",
        title: "Answer the Star on GitHub card",
        summary: "Answer the one-time \"Star CodeShellManager on GitHub\" card: `star` opens the repository in the browser and never asks again, `later` asks again after 7 more days of use, `never` never asks again. App and CLI only.",
        toolset: Toolset::App,
        effects: Effects::MUTATES_STATE.union(Effects::LAUNCHES_PROCESS),
        input_schema: schema_of::<AnswerParams>,
        run: star_nudge_answer,
    }]
}

/// The card answers for the person, so an MCP client may not answer it (refused before any
/// consent card).
pub(super) fn precheck(id: &str, caller: &Caller) -> Option<ToolError> {
    (id == "star_nudge_answer" && caller.is_external()).then(|| ToolError::Refused("the Star on GitHub card is the person's to answer; answer in the app".into()))
}

/// Whether the card is shown now (the snapshot's `star_nudge`).
pub(crate) fn due(state: &crate::state::State) -> bool {
    state.options.writes_state() && state.app.star_nudge.due()
}

/// On every engine wake-up: count today once, in a run that saves state.
pub(crate) fn tick(ctx: &mut Ctx<'_>) {
    if !ctx.state.options.writes_state() {
        return;
    }
    let day = star_nudge::day_of(crate::session::now_ms());
    if ctx.state.app.star_nudge.note_day(day) {
        ctx.state.persist();
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct AnswerParams {
    /// `star`, `later` or `never`.
    answer: String,
}

fn star_nudge_answer(ctx: &mut Ctx<'_>, params: Value) -> Reply {
    if ctx.caller.is_external() {
        return Err(ToolError::Refused("the Star on GitHub card is the person's to answer; answer in the app".into()));
    }
    let p: AnswerParams = parse_params(params)?;
    let Some(answer) = Answer::parse(p.answer.trim()) else {
        return Err(ToolError::InvalidParams("`answer` is `star`, `later` or `never`".into()));
    };
    ctx.state.app.star_nudge.answer(answer);
    ctx.state.persist();
    let message = match answer {
        Answer::Star => {
            (ctx.state.options.url_opener)(star_nudge::REPO_URL.to_owned());
            "Thank you! Opening CodeShellManager on GitHub."
        }
        Answer::Later => "We'll ask again in a week or so.",
        Answer::Never => "We won't ask again.",
    };
    Ok(ToolOutput::new(message, json!({"answer": p.answer.trim(), "url": (answer == Answer::Star).then_some(star_nudge::REPO_URL)})))
}
