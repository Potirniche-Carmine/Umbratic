//! Who sits on a seat the person left on Auto.
//!
//! This is the one place that says which CLI, and which of its models, is the best for a seat now: change it here
//! when that changes. The lead and the reviewer sit on a CLI's strongest model (on Claude Code, on Opus), and the
//! workers on its everyday one, all at a balanced effort. A model is named by its id as its CLI lists it, or by
//! words of its name for the ones that come after it, and a CLI that lists none of them gives the first model it
//! lists.

use crate::model::ProviderId::{Antigravity, Claude, Codex, Grok};
use crate::model::{Limit, Model, ProviderId, Seat, Seating, TeamSetup, DEFAULT};

/// The lead plans the work and answers the person.
const LEAD: [ProviderId; 4] = [Claude, Codex, Antigravity, Grok];
/// The workers do the tasks, several at a time.
const WORKERS: [ProviderId; 4] = [Antigravity, Claude, Codex, Grok];
/// The reviewer verifies what a worker did, on another CLI than the lead's when there is one: a second opinion.
const REVIEWER: [ProviderId; 4] = [Antigravity, Claude, Codex, Grok];

/// A CLI's strongest models, the strongest first: for the lead and the reviewer.
fn strongest(id: ProviderId) -> &'static [&'static str] {
    match id {
        Claude => &["fable"],
        Codex => &["gpt-6.2-astra", "astra"],
        // Its orchestrator, which is named after Neon too, is a team of its own and not a seat on this one.
        Antigravity => &["gemini-4-neon", "gemini 4 neon"],
        Grok => &[],
    }
}

/// A CLI's model for everyday work: for the workers, who do most of it. It is the one its maker has it use when
/// none is chosen, or on the plans without its strongest.
fn everyday(id: ProviderId) -> &'static [&'static str] {
    match id {
        Claude => &["opus"],
        Codex => &["gpt-6.2-sol", "sol"],
        Antigravity => &["gemini-4-hydrogen", "hydrogen"],
        // The first model it lists is its default.
        Grok => &[],
    }
}

/// A CLI that is signed in: the models it lists, and the usage limits it reports.
#[derive(Clone, Copy)]
pub struct Connected<'a> {
    pub id: ProviderId,
    pub models: &'a [Model],
    pub limits: &'a [Limit],
}

/// Whether the account has a model its CLI lists. Claude Code lists Fable for every account, and on a plan without
/// it bills it to usage credits without asking: an account that has it reports a usage limit of its own for it.
fn included(connected: Connected, model: &Model) -> bool {
    let limited = || connected.limits.iter().filter_map(|limit| limit.label.as_deref()).any(|label| label.to_lowercase().contains("fable"));
    connected.id != Claude || !model.id.contains("fable") || limited()
}

/// A balanced effort on a model: medium, or the nearest of it the model takes.
fn effort(efforts: &[String]) -> String {
    let taken = ["medium", "high", "low"].iter().find(|want| efforts.iter().any(|effort| effort == *want)).map(|found| (*found).to_owned());
    taken.or(efforts.first().cloned()).unwrap_or_else(|| DEFAULT.to_owned())
}

/// A seat on a CLI: on its strongest model the account has when the seat is a `strong` one (never Fable on Claude
/// Code), and on its everyday one otherwise. A CLI that lists neither kind gives the other.
fn seat(connected: Connected, strong: bool) -> Seat {
    let named = |name: &&str| {
        let has = |model: &&Model| [&model.id, &model.label].iter().any(|said| said.to_lowercase().contains(*name));
        let models = || connected.models.iter().filter(|model| included(connected, model));
        models().find(|model| model.id == *name).or_else(|| models().find(has))
    };
    let use_strong = strong && connected.id != Claude;
    let (wanted, then) = if use_strong { (strongest(connected.id), everyday(connected.id)) } else { (everyday(connected.id), strongest(connected.id)) };
    match wanted.iter().chain(then).find_map(named).or(connected.models.first()) {
        Some(model) => Seat { provider: connected.id, model: model.id.clone(), effort: effort(&model.efforts), fast: false },
        None => Seat { provider: connected.id, model: DEFAULT.to_owned(), effort: DEFAULT.to_owned(), fast: false },
    }
}

/// The team as it works now: each seat the person pinned as they pinned it, and each one on Auto on the best CLI
/// for it that is signed in. The reviewer on Auto sits on another CLI than the lead's when there is one. While no
/// CLI is signed in, a seat on Auto is on Claude Code's default model.
pub fn seated(setup: &TeamSetup, connected: &[Connected]) -> Seating {
    let best = |order: &[ProviderId], but: Option<ProviderId>| {
        let signed_in = |id: &ProviderId| connected.iter().find(|connected| connected.id == *id).copied();
        order.iter().filter(|id| Some(**id) != but).find_map(signed_in).or_else(|| order.iter().find_map(signed_in))
    };
    let unseated = || Seat { provider: Claude, model: DEFAULT.to_owned(), effort: DEFAULT.to_owned(), fast: false };
    let auto = |order: &[ProviderId], but: Option<ProviderId>, strong: bool| best(order, but).map(|on| seat(on, strong)).unwrap_or_else(unseated);
    let lead = setup.lead.clone().unwrap_or_else(|| auto(&LEAD, None, true));
    let workers = setup.workers.iter().map(|worker| worker.clone().unwrap_or_else(|| auto(&WORKERS, None, false))).collect();
    let reviewer = setup.review.then(|| setup.reviewer.clone().unwrap_or_else(|| auto(&REVIEWER, Some(lead.provider), true)));
    Seating { lead, workers, reviewer, access: setup.access }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Access;

    fn models(listed: &[(&str, &str, &[&str])]) -> Vec<Model> {
        let model = |(id, label, efforts): &(&str, &str, &[&str])| Model {
            id: (*id).to_owned(),
            label: (*label).to_owned(),
            efforts: efforts.iter().map(|effort| (*effort).to_owned()).collect(),
            context_window: None,
            fast: false,
        };
        listed.iter().map(model).collect()
    }

    /// What a seat is on, as "CLI model effort".
    fn on(seat: &Seat) -> String {
        format!("{} {} {}", seat.provider.as_str(), seat.model, seat.effort)
    }

    #[test]
    fn seats_on_auto_sit_on_the_best_that_is_signed_in() {
        let all = ["low", "medium", "high", "xhigh", "max"];
        let claude = models(&[("opus", "Opus", &all), ("fable", "Fable", &all), ("sonnet", "Sonnet", &all)]);
        // Each lists an older or a lesser model of the same name before the one that is meant.
        let codex = models(&[
            ("gpt-6-astra", "GPT-6 Astra", &["low", "high"]),
            ("gpt-6.1-sol", "GPT-6.1 Sol", &["low", "medium"]),
            ("gpt-6.2-sol", "GPT-6.2 Sol", &["low", "medium", "high"]),
            ("gpt-6.2-astra", "GPT-6.2 Astra", &["medium", "high"]),
        ]);
        let listed = models(&[
            ("gemini-pro-orchestrator-neon", "Orchestrator (Neon)", &[]),
            ("gemini-4-hydrogen", "Gemini 4 Hydrogen", &["low", "medium", "high"]),
            ("gemini-4-neon-max", "Gemini 4 Neon (Deep)", &[]),
            ("gemini-4-neon", "Gemini 4 Neon", &["low", "high", "xhigh"]),
        ]);
        let grok = models(&[("grok-4.7", "grok-4.7", &["low", "medium", "high"]), ("grok-4.6", "grok-4.6", &["low", "medium", "high"])]);
        let limit = |label: Option<&str>| Limit { minutes: 10_080, used: 1.0, resets_at: None, label: label.map(str::to_owned) };
        let fable = [limit(None), limit(Some("Fable weekly limit"))];
        let connected = |id, models, limits| Connected { id, models, limits };
        let claude = connected(Claude, &claude, &fable);
        let (codex, antigravity, grok) = (connected(Codex, &codex, &[]), connected(Antigravity, &listed, &[]), connected(Grok, &grok, &[]));
        let auto = TeamSetup { workers: vec![None; 2], ..TeamSetup::default() };
        let seats = |team: &Seating| (on(&team.lead), team.workers.iter().map(on).collect::<Vec<_>>().join(", "), team.reviewer.as_ref().map(on));
        let said = |lead: &str, workers: &str, reviewer: &str| (lead.to_owned(), [workers; 2].join(", "), Some(reviewer.to_owned()));

        // Everything signed in: the lead on Claude's Opus (never Fable), the workers on Antigravity's everyday model,
        // and the reviewer on the strongest of the best CLI that is not the lead's. Neon has no medium, so high.
        let everything = seated(&auto, &[claude, codex, antigravity, grok]);
        assert_eq!(seats(&everything), said("claude opus medium", "antigravity gemini-4-hydrogen medium", "antigravity gemini-4-neon high"));
        assert_eq!(everything.access, Access::Auto);
        // Without Antigravity the workers are on Claude's everyday model and the reviewer on Codex's strongest.
        assert_eq!(seats(&seated(&auto, &[codex, claude])), said("claude opus medium", "claude opus medium", "codex gpt-6.2-astra medium"));
        // One CLI takes every seat. Grok's is the first model it lists.
        assert_eq!(seats(&seated(&auto, &[codex])), said("codex gpt-6.2-astra medium", "codex gpt-6.2-sol medium", "codex gpt-6.2-astra medium"));
        assert_eq!(seats(&seated(&auto, &[grok])), said("grok grok-4.7 medium", "grok grok-4.7 medium", "grok grok-4.7 medium"));
        // A CLI that lists none of its everyday models has its workers on its strongest, and one that has not
        // listed its models yet sits on its default.
        let paid = connected(Antigravity, &listed[2..], &[]);
        assert_eq!(seats(&seated(&auto, &[paid])).1, ["antigravity gemini-4-neon high"; 2].join(", "));
        assert_eq!(seats(&seated(&auto, &[connected(Codex, &[], &[])])).0, "codex default default");
        // With no CLI signed in, a seat on Auto is on Claude Code's default.
        assert_eq!(seats(&seated(&auto, &[])).0, "claude default default");

        // A pinned seat stays as the person pinned it, and the reviewer on Auto moves off the lead's CLI; with the
        // reviewer off there is none.
        let pinned = Seat { provider: Codex, model: "gpt-6.2-astra".into(), effort: "high".into(), fast: false };
        let theirs = TeamSetup { lead: Some(pinned.clone()), workers: vec![None, Some(pinned.clone())], reviewer: None, review: true, access: Access::Read };
        let team = seated(&theirs, &[claude, codex]);
        assert_eq!(seats(&team), ("codex gpt-6.2-astra high".into(), "claude opus medium, codex gpt-6.2-astra high".into(), Some("claude opus medium".into())));
        assert_eq!(team.access, Access::Read);
        assert_eq!(seated(&TeamSetup { review: false, ..theirs }, &[claude]).reviewer, None);
    }
}
