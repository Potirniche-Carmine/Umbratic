//! Who sits on a seat the person left on Auto.
//!
//! A seat on Auto runs on its CLI's own default model at the CLI's default effort: the model the CLI marks as its
//! default when it marks one, so the interface can name it, and otherwise none at all, so the CLI picks. Which CLI
//! is chosen by how much room each has under its usage limits: the lead on the first CLI with room, the workers
//! spread across the CLIs with the most, and the reviewer on another CLI than theirs. No model is named here.
//!
//! Auto never seats OpenCode: its models are its maker's free hosted ones and whatever the person set up in it, so it
//! has no default of its own to sit on, and it reports no usage limits to weigh room by. It is in none of the orders
//! below; a seat the person pins to it, and a direct message with it, run on it as any other.

use crate::model::ProviderId::{Antigravity, Claude, Codex, Grok};
use crate::model::{Limit, Model, ProviderId, Seat, Seating, TeamSetup, DEFAULT};

/// A CLI whose most-used limit window is at this many percent or more has no room for an Auto seat: its work moves.
pub const LIMIT_MOVE: f64 = 95.0;

/// The lead plans the work and answers the person: the first CLI of these with room. The reviewer prefers this order
/// too.
const LEAD: [ProviderId; 4] = [Claude, Codex, Antigravity, Grok];
/// Breaks ties between workers' CLIs with the same room.
const WORKERS: [ProviderId; 4] = [Antigravity, Claude, Codex, Grok];

/// A CLI that is signed in: the models it lists, the usage limits it reports, and whether it is at a limit now.
#[derive(Clone, Copy)]
pub struct Connected<'a> {
    pub id: ProviderId,
    pub models: &'a [Model],
    pub limits: &'a [Limit],
    /// A turn stopped at its limit, or a window of it is full, and it has not reset yet.
    pub exhausted: bool,
}

impl Connected<'_> {
    /// How much of its most-used limit window is used, in percent. None reported counts as nothing used.
    pub fn used(&self) -> f64 {
        self.limits.iter().map(|limit| limit.used).fold(0.0, f64::max)
    }

    /// How much room it has under its limits, in percent.
    pub fn headroom(&self) -> f64 {
        100.0 - self.used()
    }

    /// Whether an Auto seat can sit on it now.
    pub fn usable(&self) -> bool {
        !self.exhausted && self.used() < LIMIT_MOVE
    }

    /// A seat on its own default model at its default effort.
    pub fn seat(&self) -> Seat {
        let model = self.models.iter().find(|model| model.default).map_or_else(|| DEFAULT.to_owned(), |model| model.id.clone());
        Seat { provider: self.id, model, effort: DEFAULT.to_owned(), fast: false }
    }
}

/// The first of `order` that is signed in and `keeps`.
fn first<'a>(order: &[ProviderId], connected: &[Connected<'a>], keeps: impl Fn(&Connected) -> bool) -> Option<Connected<'a>> {
    order.iter().find_map(|id| connected.iter().find(|connected| connected.id == *id && keeps(connected)).copied())
}

/// The CLIs with room, the most room first; ties in the workers' order.
fn spread<'a>(connected: &[Connected<'a>]) -> Vec<Connected<'a>> {
    let mut usable: Vec<Connected> = connected.iter().filter(|connected| connected.usable() && WORKERS.contains(&connected.id)).copied().collect();
    let rank = |id: ProviderId| WORKERS.iter().position(|each| *each == id).unwrap_or(WORKERS.len());
    usable.sort_by(|a, b| b.headroom().total_cmp(&a.headroom()).then(rank(a.id).cmp(&rank(b.id))));
    usable
}

/// Where Auto work on `from` goes when `from` is at its limit: the CLI with the most room of the others.
pub fn elsewhere(connected: &[Connected], from: ProviderId) -> Option<Seat> {
    spread(connected).into_iter().find(|connected| connected.id != from).map(|connected| connected.seat())
}

/// The team as it works now: each seat the person pinned as they pinned it, and each one on Auto on a CLI with room.
/// While no CLI is signed in, a seat on Auto is on Claude Code's default.
pub fn seated(setup: &TeamSetup, connected: &[Connected]) -> Seating {
    let unseated = || Seat { provider: Claude, model: DEFAULT.to_owned(), effort: DEFAULT.to_owned(), fast: false };
    let any = |order: &[ProviderId]| first(order, connected, |_| true).map(|on| on.seat());
    let lead = setup.lead.clone().unwrap_or_else(|| first(&LEAD, connected, |on| on.usable()).map(|on| on.seat()).or_else(|| any(&LEAD)).unwrap_or_else(unseated));

    let spread = spread(connected);
    let mut auto = 0;
    let workers: Vec<Seat> = setup
        .workers
        .iter()
        .map(|worker| {
            worker.clone().unwrap_or_else(|| {
                let on = (!spread.is_empty()).then(|| spread[auto % spread.len()].seat());
                auto += 1;
                on.or_else(|| any(&WORKERS)).unwrap_or_else(unseated)
            })
        })
        .collect();

    let reviewer = setup.review.then(|| {
        setup.reviewer.clone().unwrap_or_else(|| {
            let theirs = |connected: &Connected| workers.iter().any(|worker| worker.provider == connected.id);
            first(&LEAD, connected, |on| on.usable() && !theirs(on) && on.id != lead.provider)
                .or_else(|| first(&LEAD, connected, |on| on.usable() && !theirs(on)))
                .or_else(|| first(&LEAD, connected, |on| on.usable()))
                .map(|on| on.seat())
                .or_else(|| any(&LEAD))
                .unwrap_or_else(unseated)
        })
    });
    Seating { lead, workers, reviewer, access: setup.access }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Access;

    /// Models by id, the one marked default when `default` names it.
    fn models(ids: &[&str], default: Option<&str>) -> Vec<Model> {
        let model = |id: &&str| Model {
            id: (*id).to_owned(),
            label: id.to_uppercase(),
            efforts: vec!["low".into(), "high".into()],
            context_window: None,
            fast: false,
            default: default == Some(*id),
            local: false,
        };
        ids.iter().map(model).collect()
    }

    fn used(percent: f64) -> Vec<Limit> {
        vec![Limit { minutes: 300, used: percent, resets_at: None, label: None }, Limit { minutes: 10_080, used: 1.0, resets_at: None, label: None }]
    }

    /// What a seat is on, as "CLI model effort".
    fn on(seat: &Seat) -> String {
        format!("{} {} {}", seat.provider.as_str(), seat.model, seat.effort)
    }

    fn seats(team: &Seating) -> (String, Vec<String>, Option<String>) {
        (on(&team.lead), team.workers.iter().map(on).collect(), team.reviewer.as_ref().map(on))
    }

    #[test]
    fn auto_seats_sit_on_each_clis_own_default_and_spread_by_room() {
        // Claude Code and Grok Build say which model is their default; Codex and Antigravity do not.
        let (claude, codex) = (models(&["a", "b"], Some("b")), models(&["c", "d"], None));
        let (agy, grok) = (models(&["e"], None), models(&["f", "g"], Some("f")));
        let none: Vec<Limit> = Vec::new();
        let (claude_used, codex_used, agy_used, grok_used) = (used(30.0), used(10.0), used(60.0), used(10.0));
        let all = [
            Connected { id: Claude, models: &claude, limits: &claude_used, exhausted: false },
            Connected { id: Codex, models: &codex, limits: &codex_used, exhausted: false },
            Connected { id: Antigravity, models: &agy, limits: &agy_used, exhausted: false },
            Connected { id: Grok, models: &grok, limits: &grok_used, exhausted: false },
        ];
        let auto = |workers: usize| TeamSetup { workers: vec![None; workers], ..TeamSetup::default() };

        // The lead on the first CLI of its order, on its marked default at its default effort. The workers on the CLIs
        // with the most room, ties in the workers' order (Codex before Grok), round and round. The reviewer on a CLI
        // no worker and not the lead is on.
        let team = seated(&auto(5), &all);
        assert_eq!(team.lead, Seat { provider: Claude, model: "b".into(), effort: DEFAULT.into(), fast: false });
        assert_eq!(
            seats(&team),
            (
                "claude b default".into(),
                vec!["codex default default", "grok f default", "claude b default", "antigravity default default", "codex default default"]
                    .into_iter()
                    .map(String::from)
                    .collect(),
                Some("claude b default".into())
            )
        );
        assert_eq!(team.access, Access::Auto);
        // With fewer workers the reviewer avoids their CLIs and the lead's.
        let two = seated(&auto(2), &all);
        assert_eq!(seats(&two).1, ["codex default default", "grok f default"]);
        assert_eq!(seats(&two).2.as_deref(), Some("antigravity default default"));

        // A CLI at 95% or more, or one marked at its limit, takes no Auto seat: the lead goes to the next in its order,
        // and so do the workers.
        let full = used(95.0);
        let mut limited = all;
        limited[0].limits = &full;
        limited[1].exhausted = true;
        let team = seated(&auto(2), &limited);
        assert_eq!(on(&team.lead), "antigravity default default");
        assert_eq!(seats(&team).1, ["grok f default", "antigravity default default"]);
        // No CLI with room: the lead on the first signed in, every Auto seat somewhere.
        let mut none_left = limited;
        none_left[2].exhausted = true;
        none_left[3].exhausted = true;
        let team = seated(&auto(1), &none_left);
        assert_eq!(seats(&team), ("claude b default".into(), vec!["antigravity default default".into()], Some("claude b default".into())));
        // No limits reported is all the room there is.
        let fresh = [Connected { id: Grok, models: &grok, limits: &none, exhausted: false }, Connected { limits: &none, ..all[1] }];
        assert_eq!(seats(&seated(&auto(2), &fresh)).1, ["codex default default", "grok f default"]);
        // With no CLI signed in, a seat on Auto is on Claude Code's default.
        assert_eq!(seats(&seated(&auto(1), &[])).0, "claude default default");

        // Work moved off a CLI goes to the one of the others with the most room.
        assert_eq!(elsewhere(&all, Codex).map(|seat| on(&seat)).as_deref(), Some("grok f default"));
        assert_eq!(elsewhere(&none_left, Claude), None);
    }

    /// OpenCode is never on an Auto seat, however much room it seems to have: only a seat pinned to it is.
    #[test]
    fn auto_never_seats_opencode() {
        let (open, codex) = (models(&["ollama/qwen3-coder"], None), models(&["c"], None));
        let (none, busy) = (Vec::new(), used(90.0));
        let only = [Connected { id: ProviderId::OpenCode, models: &open, limits: &none, exhausted: false }];
        let auto = TeamSetup { workers: vec![None, None], review: true, ..TeamSetup::default() };
        let team = seated(&auto, &only);
        assert_eq!(seats(&team), ("claude default default".into(), vec!["claude default default".into(); 2], Some("claude default default".into())));
        let both = [only[0], Connected { id: Codex, models: &codex, limits: &busy, exhausted: false }];
        let team = seated(&auto, &both);
        assert_eq!(seats(&team), ("codex default default".into(), vec!["codex default default".into(); 2], Some("codex default default".into())));
        assert_eq!(elsewhere(&both, Codex), None);
        let pinned = Seat { provider: ProviderId::OpenCode, model: "ollama/qwen3-coder".into(), effort: DEFAULT.into(), fast: false };
        let team = seated(&TeamSetup { workers: vec![Some(pinned.clone())], ..TeamSetup::default() }, &both);
        assert_eq!(team.workers, vec![pinned]);
    }

    #[test]
    fn pinned_seats_stay_as_pinned() {
        let codex = models(&["c"], None);
        let claude = models(&["b"], Some("b"));
        let full = used(99.0);
        let none: Vec<Limit> = Vec::new();
        let connected =
            [Connected { id: Claude, models: &claude, limits: &none, exhausted: false }, Connected { id: Codex, models: &codex, limits: &full, exhausted: true }];
        let pinned = Seat { provider: Codex, model: "c".into(), effort: "high".into(), fast: false };
        let theirs = TeamSetup { lead: Some(pinned.clone()), workers: vec![None, Some(pinned.clone())], reviewer: None, review: true, access: Access::Read };
        let team = seated(&theirs, &connected);
        assert_eq!(seats(&team), ("codex c high".into(), vec!["claude b default".into(), "codex c high".into()], Some("claude b default".into())));
        assert_eq!(team.access, Access::Read);
        assert_eq!(seated(&TeamSetup { review: false, ..theirs }, &connected).reviewer, None);
    }
}
