//! Who sits where on an automatic team.
//!
//! This is the one place that says which CLI, and which of its models, is the best for a seat now: change it here
//! when that changes. The person may choose the CLI of the lead, of the workers and of the reviewer; the model is
//! never theirs to choose here. The lead and the reviewer sit on a CLI's strongest model (on Claude Code, only at
//! Thorough speed, and otherwise on Opus), and the workers on its everyday one. A model is named by its id as its
//! CLI lists it, or by words of its name for the ones that come after it, and a CLI that lists none of them gives
//! the first model it lists.

use crate::model::ProviderId::{Antigravity, Claude, Codex, Grok};
use crate::model::{Access, Auto, Limit, Model, ProviderId, Seat, Speed, TeamChoice, DEFAULT};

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

/// The effort a speed means on a model: low, medium or high, or the nearest of them the model takes.
fn effort(efforts: &[String], speed: Speed) -> String {
    let wanted = match speed {
        Speed::Fast => ["low", "medium", "high"],
        Speed::Balanced => ["medium", "high", "low"],
        Speed::Thorough => ["high", "xhigh", "medium"],
    };
    let taken = wanted.iter().find(|want| efforts.iter().any(|effort| effort == *want)).map(|found| (*found).to_owned());
    taken.or(efforts.first().cloned()).unwrap_or_else(|| DEFAULT.to_owned())
}

/// A seat on a CLI, at the effort the speed means: on its strongest model the account has when the seat is a
/// `strong` one (for Claude Code, only at `Speed::Thorough`), and on its everyday one otherwise. A CLI that
/// lists neither kind gives the other.
fn seat(connected: Connected, strong: bool, speed: Speed) -> Seat {
    let named = |name: &&str| {
        let has = |model: &&Model| [&model.id, &model.label].iter().any(|said| said.to_lowercase().contains(*name));
        let models = || connected.models.iter().filter(|model| included(connected, model));
        models().find(|model| model.id == *name).or_else(|| models().find(has))
    };
    let use_strong = strong && (connected.id != Claude || speed == Speed::Thorough);
    let (wanted, then) = if use_strong { (strongest(connected.id), everyday(connected.id)) } else { (everyday(connected.id), strongest(connected.id)) };
    match wanted.iter().chain(then).find_map(named).or(connected.models.first()) {
        Some(model) => Seat { provider: connected.id, model: model.id.clone(), effort: effort(&model.efforts, speed) },
        None => Seat { provider: connected.id, model: DEFAULT.to_owned(), effort: DEFAULT.to_owned() },
    }
}

/// A team as it works now. One of the person's own is as they chose it. An automatic one has each role on the CLI
/// the person chose for it, or on the best one for it when they chose none or theirs is not signed in, with `most`
/// workers, of whom the lead starts as many as a request needs; while no CLI is signed in it has the seats it keeps.
pub fn seated(team: &TeamChoice, connected: &[Connected], most: usize) -> TeamChoice {
    if team.resolved_mode() != crate::model::TeamMode::Auto {
        return team.clone();
    }
    let Some(auto) = &team.auto else { return team.clone() };
    let signed_in = |id: &ProviderId| connected.iter().find(|connected| connected.id == *id).copied();
    let best = |order: &[ProviderId], but: Option<ProviderId>| order.iter().filter(|id| Some(**id) != but).find_map(signed_in);
    let on = |chosen: Option<ProviderId>, order: &[ProviderId]| chosen.as_ref().and_then(signed_in).or_else(|| best(order, None));
    let (Some(lead), Some(workers)) = (on(auto.lead, &LEAD), on(auto.workers, &WORKERS)) else { return team.clone() };
    let reviewer = auto.reviewer.as_ref().and_then(signed_in).or_else(|| best(&REVIEWER, Some(lead.id))).unwrap_or(lead);
    TeamChoice {
        lead: seat(lead, true, auto.speed),
        workers: vec![seat(workers, false, auto.speed); most.max(1)],
        reviewer: Some(seat(reviewer, true, auto.speed)),
        access: team.access,
        auto: team.auto.clone(),
        mode: Some(crate::model::TeamMode::Auto),
        customized: team.customized,
    }
}

/// The team a folder's first workstream starts with: automatic, keeping a single worker for the first time the
/// person switches to a custom team.
pub fn first(connected: &[Connected], access: Access) -> TeamChoice {
    let unchosen = || Seat { provider: Claude, model: DEFAULT.to_owned(), effort: DEFAULT.to_owned() };
    let unseated = TeamChoice {
        lead: unchosen(),
        workers: vec![unchosen()],
        reviewer: Some(unchosen()),
        access,
        auto: Some(Auto::default()),
        mode: Some(crate::model::TeamMode::Auto),
        customized: false,
    };
    seated(&unseated, connected, 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn models(listed: &[(&str, &str, &[&str])]) -> Vec<Model> {
        let model = |(id, label, efforts): &(&str, &str, &[&str])| Model {
            id: (*id).to_owned(),
            label: (*label).to_owned(),
            efforts: efforts.iter().map(|effort| (*effort).to_owned()).collect(),
            context_window: None,
        };
        listed.iter().map(model).collect()
    }

    /// What a seat is on, as "CLI model effort".
    fn on(seat: &Seat) -> String {
        format!("{} {} {}", seat.provider.as_str(), seat.model, seat.effort)
    }

    #[test]
    fn an_automatic_team_sits_on_the_best_that_is_signed_in() {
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
        let (weekly, fable) = ([limit(None), limit(Some("Opus weekly limit"))], [limit(None), limit(Some("Fable weekly limit"))]);
        let connected = |id, models, limits| Connected { id, models, limits };
        // Claude Code on a plan with Fable and on one without, and the others, whose limits say nothing of a model.
        let (claude, plain) = (connected(Claude, &claude, &fable), connected(Claude, &claude, &weekly));
        let (codex, antigravity, grok) = (connected(Codex, &codex, &[]), connected(Antigravity, &listed, &[]), connected(Grok, &grok, &[]));
        let unchosen = |speed| Auto { speed, ..Auto::default() };
        let team = |connected: &[Connected], auto: Auto| seated(&TeamChoice { auto: Some(auto), ..first(&[], Access::Read) }, connected, 3);
        let seats = |team: &TeamChoice| (on(&team.lead), team.workers.iter().map(on).collect::<Vec<_>>().join(", "), on(team.reviewer.as_ref().unwrap()));
        let said = |lead: &str, workers: &str, reviewer: &str| (lead.to_owned(), [workers; 3].join(", "), reviewer.to_owned());

        // Everything signed in: the lead on Claude's everyday model at Balanced speed, the workers on Antigravity's
        // everyday model, and the reviewer on the strongest of the best CLI that is not the lead's. Antigravity's
        // Neon has no medium effort, so balanced is its high.
        let everything = team(&[claude, codex, antigravity, grok], unchosen(Speed::Balanced));
        assert_eq!(seats(&everything), said("claude opus medium", "antigravity gemini-4-hydrogen medium", "antigravity gemini-4-neon high"));
        assert_eq!((everything.access, &everything.auto), (Access::Read, &Some(Auto::default())));
        // Without Antigravity the workers are on Claude's everyday model and the reviewer on Codex's strongest.
        assert_eq!(seats(&team(&[codex, claude], unchosen(Speed::Thorough))), said("claude fable high", "claude opus high", "codex gpt-6.2-astra high"));
        // On a plan without Fable, Claude's strongest is its everyday one.
        assert_eq!(seats(&team(&[plain], unchosen(Speed::Balanced))), said("claude opus medium", "claude opus medium", "claude opus medium"));
        // One CLI takes every seat. Grok's is the first model it lists, and Antigravity's without Neon is Hydrogen.
        let alone = seats(&team(&[codex], unchosen(Speed::Balanced)));
        assert_eq!(alone, said("codex gpt-6.2-astra medium", "codex gpt-6.2-sol medium", "codex gpt-6.2-astra medium"));
        assert_eq!(seats(&team(&[grok], unchosen(Speed::Fast))), said("grok grok-4.7 low", "grok grok-4.7 low", "grok grok-4.7 low"));
        let free = connected(Antigravity, &listed[..2], &[]);
        assert_eq!(seats(&team(&[free], unchosen(Speed::Balanced))).0, "antigravity gemini-4-hydrogen medium");
        // A CLI that lists none of its everyday models has its workers on its strongest, and one that has not
        // listed its models yet sits on its default.
        let paid = connected(Antigravity, &listed[2..], &[]);
        assert_eq!(seats(&team(&[paid], unchosen(Speed::Fast))).1, ["antigravity gemini-4-neon low"; 3].join(", "));
        assert_eq!(seats(&team(&[connected(Codex, &[], &[])], unchosen(Speed::Balanced))).0, "codex default default");

        // The person chooses a role's CLI and never its model: Codex leads on its strongest and works on its
        // everyday one, and the reviewer nobody chose moves off the lead's CLI.
        let chosen = Auto { lead: Some(Codex), workers: Some(Codex), ..Auto::default() };
        let theirs = team(&[claude, codex, antigravity, grok], chosen.clone());
        assert_eq!(seats(&theirs), said("codex gpt-6.2-astra medium", "codex gpt-6.2-sol medium", "antigravity gemini-4-neon high"));
        assert_eq!(theirs.auto, Some(chosen.clone()));
        // A reviewer they chose stays where they put it, on the lead's CLI too.
        let same = Auto { reviewer: Some(Codex), ..chosen.clone() };
        assert_eq!(seats(&team(&[claude, codex, antigravity], same)).2, "codex gpt-6.2-astra medium");
        // A CLI they chose that is not signed in gives its role to the best one that is, and keeps the choice.
        let away = team(&[claude, grok], chosen.clone());
        assert_eq!(seats(&away), said("claude opus medium", "claude opus medium", "grok grok-4.7 medium"));
        assert_eq!(away.auto, Some(chosen));

        // With no CLI signed in an automatic team has the seats it keeps, and a team of the person's own is never
        // seated again.
        let kept = TeamChoice { auto: Some(Auto { lead: Some(Grok), ..unchosen(Speed::Fast) }), ..first(&[claude, codex], Access::Auto) };
        assert_eq!(seated(&kept, &[], 6), kept);
        assert_eq!(
            (on(&kept.lead), kept.workers.iter().map(on).collect::<Vec<_>>(), on(kept.reviewer.as_ref().unwrap())),
            ("claude opus medium".to_owned(), vec!["claude opus medium".to_owned()], "codex gpt-6.2-astra medium".to_owned())
        );
        let own = TeamChoice { auto: None, mode: None, ..kept };
        assert_eq!(seated(&own, &[grok], 6), own);
    }

    #[test]
    fn claude_strong_seats_use_fable_only_when_thorough() {
        let all = ["low", "medium", "high", "xhigh", "max"];
        let listed = models(&[("opus", "Opus", &all), ("fable", "Fable", &all), ("sonnet", "Sonnet", &all)]);
        let limit = |label: Option<&str>| Limit { minutes: 10_080, used: 1.0, resets_at: None, label: label.map(str::to_owned) };
        let fable = [limit(None), limit(Some("Fable weekly limit"))];
        let weekly = [limit(None), limit(Some("Opus weekly limit"))];
        let claude = Connected { id: Claude, models: &listed, limits: &fable };
        let plain = Connected { id: Claude, models: &listed, limits: &weekly };
        let seat_for = |connected: Connected, speed| seated(&TeamChoice { auto: Some(Auto { speed, ..Auto::default() }), ..first(&[], Access::Read) }, &[connected], 1);

        let fast = seat_for(claude, Speed::Fast);
        assert_eq!((on(&fast.lead), on(&fast.workers[0]), on(fast.reviewer.as_ref().unwrap())), ("claude opus low".to_owned(), "claude opus low".to_owned(), "claude opus low".to_owned()));

        let balanced = seat_for(claude, Speed::Balanced);
        assert_eq!((on(&balanced.lead), on(&balanced.workers[0]), on(balanced.reviewer.as_ref().unwrap())), ("claude opus medium".to_owned(), "claude opus medium".to_owned(), "claude opus medium".to_owned()));

        let thorough = seat_for(claude, Speed::Thorough);
        assert_eq!((on(&thorough.lead), on(&thorough.workers[0]), on(thorough.reviewer.as_ref().unwrap())), ("claude fable high".to_owned(), "claude opus high".to_owned(), "claude fable high".to_owned()));

        let thorough_plain = seat_for(plain, Speed::Thorough);
        assert_eq!((on(&thorough_plain.lead), on(&thorough_plain.workers[0]), on(thorough_plain.reviewer.as_ref().unwrap())), ("claude opus high".to_owned(), "claude opus high".to_owned(), "claude opus high".to_owned()));
    }
}
