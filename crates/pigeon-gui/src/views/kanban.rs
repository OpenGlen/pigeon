//! The board: a project's step tickets by where they stand, and one ticket (or
//! the complete plan) beside it.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, Context, Entity, EventEmitter, FontWeight, Hsla, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window, div,
};
use pigeon_protocol::tickets::{Lane, Ticket, TicketKind, TicketStatus, why};

use crate::state::Store;
use crate::theme::{MONO_FONT, Tokens, px, tokens};
use crate::ui;
use crate::views::board::project_name;

pub enum BoardEvent {
    /// The session of a run: live, or its file.
    OpenSession {
        agent: Option<String>,
        path: Option<String>,
    },
}

pub struct BoardView {
    store: Entity<Store>,
    project: String,
    /// Only this main ticket's steps.
    root: Option<i64>,
    /// The ticket in the side panel.
    open: Option<i64>,
    /// Plans that are over, too.
    finished: bool,
}

impl EventEmitter<BoardEvent> for BoardView {}

/// A project's main tickets, newest first.
pub fn plans<'a>(all: &'a [Ticket], project: &str, finished: bool) -> Vec<&'a Ticket> {
    all.iter()
        .filter(|t| t.kind == TicketKind::Plan && t.project == project)
        .filter(|t| finished || !t.status.over())
        .collect()
}

/// The cards of each column: steps of these plans, in plan order.
pub fn columns<'a>(all: &'a [Ticket], roots: &[i64]) -> Vec<(Lane, Vec<&'a Ticket>)> {
    Lane::ALL
        .into_iter()
        .map(|lane| {
            let cards = all
                .iter()
                .filter(|t| t.kind == TicketKind::Step && t.lane == lane && roots.contains(&t.root))
                .collect();
            (lane, cards)
        })
        .collect()
}

/// (finished, all) of what's directly under a ticket.
pub fn progress(all: &[Ticket], id: i64) -> (usize, usize) {
    all.iter()
        .filter(|t| t.parent == Some(id))
        .fold((0, 0), |(d, n), t| {
            (d + usize::from(t.status.over()), n + 1)
        })
}

/// Where a ticket stands, in words. A main ticket goes by its steps.
pub fn stands(k: &Ticket, all: &[Ticket]) -> String {
    if k.status == TicketStatus::Cancelled {
        return "Cancelled".into();
    }
    if k.kind != TicketKind::Plan || k.status.over() {
        return k.lane.title().into();
    }
    let steps = || all.iter().filter(|s| s.parent == Some(k.id));
    let (done, n) = progress(all, k.id);
    let lane = [Lane::NeedsYou, Lane::InProgress]
        .into_iter()
        .find(|l| steps().any(|s| s.lane == *l));
    match lane {
        Some(l) => format!("{} · {done} of {n} steps done", l.title()),
        None => format!("{done} of {n} steps done"),
    }
}

/// What the user can do with a ticket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Start(&'static str),
    Continue,
    /// Start no more steps.
    Pause,
    /// And stop the sessions at work.
    Stop,
    Set(&'static str, &'static str),
}

impl Act {
    fn label(self) -> &'static str {
        match self {
            Act::Start("accept-edits") => "Start, accept edits",
            Act::Start(_) => "Start",
            Act::Continue => "Continue",
            Act::Pause => "Pause",
            Act::Stop => "Stop",
            Act::Set(_, label) => label,
        }
    }
    fn main(self) -> bool {
        matches!(self, Act::Start("default") | Act::Continue)
    }
}

pub fn actions(k: &Ticket, all: &[Ticket]) -> Vec<Act> {
    let mut out = Vec::new();
    let start = [Act::Start("default"), Act::Start("accept-edits")];
    if k.status.over() {
        return vec![Act::Set("open", "Reopen")];
    }
    match k.kind {
        TicketKind::Plan => {
            let at_work = all.iter().any(|t| t.root == k.id && t.status.active());
            if k.working {
                out.push(Act::Pause);
            } else {
                out.extend(start);
            }
            if at_work {
                out.push(Act::Stop);
            } else {
                out.push(Act::Set("cancelled", "Cancel plan"));
            }
        }
        TicketKind::Step if k.status.active() => out.push(Act::Stop),
        TicketKind::Step => {
            if k.status == TicketStatus::NeedsYou {
                let free = k.open_blockers().next().is_none();
                if free && k.runs.iter().any(|r| r.session_path.is_some()) {
                    out.push(Act::Continue);
                }
                if free {
                    out.extend(start);
                }
                out.push(Act::Set("open", "Back to ready"));
            } else if k.lane == Lane::Ready {
                out.extend(start);
            }
            out.push(Act::Set("done", "Mark done"));
            out.push(Act::Set("cancelled", "Cancel"));
        }
        TicketKind::Substep => {
            out.push(Act::Set("done", "Mark done"));
            out.push(Act::Set("cancelled", "Cancel"));
        }
    }
    out
}

/// A running ticket whose session waits for an answer needs the user too.
pub fn waiting(k: &Ticket, agents: &[pigeon_protocol::AgentInfo]) -> bool {
    k.status.active()
        && k.runs
            .iter()
            .filter(|r| r.ended.is_none())
            .filter_map(|r| r.agent_id.as_ref())
            .any(|a| {
                agents
                    .iter()
                    .any(|x| x.id == *a && x.status == pigeon_protocol::AgentStatus::Waiting)
            })
}

fn lane_color(l: Lane, t: &Tokens) -> Hsla {
    match l {
        Lane::Blocked => t.dim,
        Lane::Ready => t.text,
        Lane::InProgress => t.blue,
        Lane::NeedsYou => t.yellow,
        Lane::Done => t.green,
    }
}

impl BoardView {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        Self {
            store,
            project: String::new(),
            root: None,
            open: None,
            finished: false,
        }
    }

    pub fn show(&mut self, project: String, cx: &mut Context<Self>) {
        if self.project != project {
            self.project = project;
            self.root = None;
            self.open = None;
        }
        self.store.update(cx, |s, cx| s.refresh_tickets(cx));
        cx.notify();
    }

    #[cfg(test)]
    pub fn open_ticket(&mut self, id: i64) {
        self.open = Some(id);
    }

    fn card(&self, k: &Ticket, all: &[Ticket], cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        let on = self.open == Some(k.id);
        let id = k.id;
        let (done, subs) = progress(all, k.id);
        let note = why(k, all);
        let plan = all
            .iter()
            .find(|p| p.id == k.root)
            .filter(|_| self.root.is_none())
            .map(|p| p.title.clone());
        v_flex()
            .id(SharedString::from(format!("card-{id}")))
            .flex_none()
            .p(px(10.))
            .gap(px(5.))
            .rounded(px(8.))
            .bg(t.s2)
            .border_1()
            .border_color(if on { t.line2 } else { t.line })
            .when(on, |d| d.bg(t.s3))
            .cursor_pointer()
            .hover(|s| s.bg(t.s3))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open = (this.open != Some(id)).then_some(id);
                cx.notify();
            }))
            .child(
                h_flex()
                    .items_start()
                    .gap(px(7.))
                    .child(
                        div()
                            .flex_none()
                            .font_family(MONO_FONT)
                            .text_size(px(11.5))
                            .text_color(t.dim)
                            .child(k.label()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .when(k.status == TicketStatus::Cancelled, |d| {
                                d.line_through().text_color(t.dim)
                            })
                            .child(k.title.clone()),
                    ),
            )
            .when(!note.is_empty(), |d| {
                d.child(
                    div()
                        .text_size(px(12.))
                        .text_color(if k.open_blockers().next().is_some() {
                            t.yellow
                        } else {
                            t.muted
                        })
                        .child(note),
                )
            })
            .when(subs > 0 || plan.is_some(), |d| {
                d.child(
                    h_flex()
                        .gap(px(8.))
                        .text_size(px(11.5))
                        .text_color(t.dim)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(plan.unwrap_or_default()),
                        )
                        .when(subs > 0, |d| d.child(format!("{done}/{subs}"))),
                )
            })
            .into_any_element()
    }

    fn column(
        &self,
        lane: Lane,
        cards: &[&Ticket],
        all: &[Ticket],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = tokens();
        let mut list = v_flex()
            .id(SharedString::from(format!("lane-{}", lane.title())))
            .flex_1()
            .min_h_0()
            .gap(px(8.))
            .overflow_y_scroll();
        for k in cards {
            list = list.child(self.card(k, all, cx));
        }
        v_flex()
            .flex_1()
            .flex_shrink_0()
            .min_w(px(160.))
            .h_full()
            .gap(px(8.))
            .child(
                h_flex()
                    .gap(px(7.))
                    .child(div().size(px(7.)).rounded_full().bg(lane_color(lane, &t)))
                    .child(div().font_weight(FontWeight::MEDIUM).child(lane.title()))
                    .child(
                        div()
                            .text_color(t.dim)
                            .text_size(px(12.))
                            .child(cards.len().to_string()),
                    ),
            )
            .child(list)
            .into_any_element()
    }

    /// The plans as filters, each with how far it is.
    fn filters(&self, plans: &[&Ticket], all: &[Ticket], cx: &mut Context<Self>) -> AnyElement {
        let mut row = h_flex().gap(px(6.)).flex_wrap();
        let chip = |id: String, label: String, on: bool| {
            let b = Button::new(SharedString::from(id)).label(label);
            if on { b.primary() } else { b.ghost() }
        };
        row = row.child(
            chip("plan-all".into(), "All plans".into(), self.root.is_none()).on_click(cx.listener(
                |this, _, _, cx| {
                    this.root = None;
                    cx.notify();
                },
            )),
        );
        for p in plans {
            let (done, n) = progress(all, p.id);
            let id = p.id;
            let title: String = p.title.chars().take(32).collect();
            row = row.child(
                chip(
                    format!("plan-{id}"),
                    format!("{} {title} · {done}/{n}", p.label()),
                    self.root == Some(id),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    // A second click closes the plan.
                    let again = this.root == Some(id) && this.open == Some(id);
                    this.root = Some(id);
                    this.open = (!again).then_some(id);
                    cx.notify();
                })),
            );
        }
        row.child(
            Button::new("plans-finished")
                .ghost()
                .label(if self.finished {
                    "Hide finished"
                } else {
                    "Show finished"
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.finished = !this.finished;
                    cx.notify();
                })),
        )
        .into_any_element()
    }

    fn actions(&self, k: &Ticket, all: &[Ticket], cx: &mut Context<Self>) -> AnyElement {
        let id = k.id;
        let mut row = h_flex().gap(px(6.)).flex_wrap();
        for a in actions(k, all) {
            let b = Button::new(SharedString::from(format!("act-{}", a.label())))
                .label(a.label())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.store.update(cx, |s, cx| match a {
                        Act::Start(mode) => s.start_ticket(id, mode, cx),
                        Act::Continue => s.continue_ticket(id, cx),
                        Act::Pause => s.pause_ticket(id, false, cx),
                        Act::Stop => s.pause_ticket(id, true, cx),
                        Act::Set(status, _) => s.set_ticket(id, status, cx),
                    });
                }));
            row = row.child(if a.main() { b.primary() } else { b });
        }
        row.into_any_element()
    }

    fn panel(&self, k: &Ticket, all: &[Ticket], cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        let part = |title: &'static str, body: AnyElement| {
            v_flex()
                .gap(px(5.))
                .child(div().text_size(px(12.)).text_color(t.dim).child(title))
                .child(body)
        };
        let mut col = v_flex().p(px(16.)).gap(px(14.));
        col = col.child(
            h_flex()
                .items_start()
                .gap(px(8.))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(3.))
                        .child(
                            div()
                                .text_size(px(15.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("{} {}", k.label(), k.title)),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(lane_color(k.lane, &t))
                                .child(stands(k, all)),
                        ),
                )
                .child(
                    Button::new("close-ticket")
                        .ghost()
                        .icon(IconName::Close)
                        .tooltip("Close")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open = None;
                            cx.notify();
                        })),
                ),
        );
        col = col.child(self.actions(k, all, cx));
        if !k.note.is_empty() {
            col = col.child(part("Note", div().child(k.note.clone()).into_any_element()));
        }
        let waits: Vec<&Ticket> = all
            .iter()
            .filter(|d| k.depends_on.contains(&d.id))
            .collect();
        if !waits.is_empty() {
            let mut l = v_flex().gap(px(4.));
            for d in waits {
                let id = d.id;
                l = l.child(
                    h_flex()
                        .id(SharedString::from(format!("dep-{id}")))
                        .gap(px(8.))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open = Some(id);
                            cx.notify();
                        }))
                        .child(div().size(px(7.)).rounded_full().bg(lane_color(d.lane, &t)))
                        .child(div().min_w_0().truncate().child(format!(
                            "{} {}",
                            d.label(),
                            d.title
                        ))),
                );
            }
            col = col.child(part("Depends on", l.into_any_element()));
        }
        if !k.blockers.is_empty() {
            let mut l = v_flex().gap(px(6.));
            for b in &k.blockers {
                let (bid, resolved) = (b.id, b.resolved);
                l = l.child(
                    h_flex()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_color(if resolved { t.dim } else { t.yellow })
                                .when(resolved, |d| d.line_through())
                                .child(b.text.clone()),
                        )
                        .child(
                            Button::new(SharedString::from(format!("blocker-{bid}")))
                                .label(if resolved { "Still blocked" } else { "Resolve" })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.store
                                        .update(cx, |s, cx| s.resolve_blocker(bid, !resolved, cx));
                                })),
                        ),
                );
            }
            col = col.child(part("Blockers", l.into_any_element()));
        }
        let subs: Vec<&Ticket> = all.iter().filter(|s| s.parent == Some(k.id)).collect();
        if !subs.is_empty() {
            let mut l = v_flex().gap(px(4.));
            for s in subs {
                let (id, step) = (s.id, s.kind == TicketKind::Step);
                let next = if s.status.over() { "open" } else { "done" };
                let (mark, color) = match s.lane {
                    Lane::Done => ("✓", t.green),
                    Lane::InProgress => ("▸", t.blue),
                    Lane::NeedsYou => ("!", t.yellow),
                    _ => ("○", t.dim),
                };
                l = l.child(
                    h_flex()
                        .id(SharedString::from(format!("sub-{id}")))
                        .items_start()
                        .gap(px(8.))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if step {
                                this.open = Some(id);
                                cx.notify();
                            } else {
                                this.store.update(cx, |st, cx| st.set_ticket(id, next, cx));
                            }
                        }))
                        .child(div().w(px(14.)).flex_none().text_color(color).child(mark))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_color(if s.status.over() { t.dim } else { t.text })
                                .child(format!("{} {}", s.label(), s.title)),
                        ),
                );
            }
            let title = if k.kind == TicketKind::Plan {
                "Steps"
            } else {
                "Sub-steps"
            };
            col = col.child(part(title, l.into_any_element()));
        }
        if !k.acceptance.is_empty() {
            col = col.child(part(
                "Done when",
                div().child(k.acceptance.clone()).into_any_element(),
            ));
        }
        if !k.files.is_empty() {
            col = col.child(part(
                "Files",
                div()
                    .font_family(MONO_FONT)
                    .text_size(px(12.))
                    .child(k.files.join("\n"))
                    .into_any_element(),
            ));
        }
        if !k.body.is_empty() {
            col = col.child(part(
                if k.kind == TicketKind::Plan {
                    "The plan"
                } else {
                    "Details"
                },
                gpui_kit::component::text::TextView::markdown(
                    SharedString::from(format!("body-{}", k.id)),
                    k.body.clone(),
                )
                .into_any_element(),
            ));
        }
        if !k.runs.is_empty() {
            let mut l = v_flex().gap(px(4.));
            for r in k.runs.iter().rev() {
                let (agent, path) = (r.agent_id.clone(), r.session_path.clone());
                let text = format!(
                    "{} · {}",
                    crate::views::history::ago(&r.started),
                    r.result.as_deref().unwrap_or("working")
                );
                l = l.child(
                    h_flex()
                        .id(SharedString::from(format!("run-{}", r.id)))
                        .gap(px(8.))
                        .when(agent.is_some() || path.is_some(), |d| d.cursor_pointer())
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(BoardEvent::OpenSession {
                                agent: agent.clone(),
                                path: path.clone(),
                            });
                        }))
                        .child(Icon::new(IconName::Bot).size(px(13.)).text_color(t.dim))
                        .child(div().min_w_0().truncate().child(text)),
                );
            }
            col = col.child(part("Sessions", l.into_any_element()));
        }
        div()
            .id("ticket-panel")
            .w(px(380.))
            .flex_none()
            .h_full()
            .border_l_1()
            .border_color(t.line)
            .bg(t.s1)
            .overflow_y_scroll()
            .child(col)
            .into_any_element()
    }
}

impl Render for BoardView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        let mut all: Vec<Ticket> = self
            .store
            .read(cx)
            .tickets
            .iter()
            .filter(|x| x.project == self.project)
            .cloned()
            .collect();
        {
            let store = self.store.read(cx);
            for k in &mut all {
                if waiting(k, &store.agents) {
                    k.lane = Lane::NeedsYou;
                    k.note = "Waiting for your answer".into();
                }
            }
        }
        let plans = plans(&all, &self.project, self.finished);
        // A plan that's over stays while it's the one being looked at.
        let roots: Vec<i64> = match self.root {
            Some(r) => vec![r],
            None => plans.iter().map(|p| p.id).collect(),
        };
        let head = v_flex()
            .px(px(20.))
            .pt(px(14.))
            .gap(px(10.))
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("Tickets · {}", project_name(&self.project))),
            )
            .child(self.filters(&plans, &all, cx));
        let body: AnyElement = if roots.is_empty() {
            ui::empty_state(
                "No open tickets",
                "Plan something in Plan only mode. When you approve the plan, its tickets appear here.",
                None,
            )
            .into_any_element()
        } else {
            let mut row = h_flex()
                .id("lanes")
                .flex_1()
                .min_h_0()
                .items_start()
                .overflow_x_scroll()
                .gap(px(12.))
                .px(px(20.))
                .py(px(14.));
            for (lane, cards) in columns(&all, &roots) {
                row = row.child(self.column(lane, &cards, &all, cx));
            }
            row.into_any_element()
        };
        let panel = self
            .open
            .and_then(|id| all.iter().find(|k| k.id == id))
            .map(|k| self.panel(k, &all, cx));
        h_flex()
            .size_full()
            .min_h_0()
            .bg(t.canvas)
            .child(v_flex().flex_1().min_w_0().h_full().child(head).child(body))
            .children(panel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket(id: i64, parent: Option<i64>, kind: TicketKind, lane: Lane) -> Ticket {
        let status = if lane == Lane::Done {
            TicketStatus::Done
        } else {
            TicketStatus::Open
        };
        Ticket {
            id,
            project: "/p".into(),
            number: id,
            kind,
            parent,
            root: if id < 10 { 1 } else { 10 },
            title: format!("t{id}"),
            body: String::new(),
            acceptance: String::new(),
            status,
            lane,
            note: String::new(),
            files: vec![],
            depends_on: vec![],
            blockers: vec![],
            runs: vec![],
            created: String::new(),
            updated: String::new(),
            working: false,
        }
    }

    #[test]
    fn what_can_be_done() {
        use TicketKind::*;
        let mut plan = ticket(1, None, Plan, Lane::Ready);
        let mut step = ticket(2, Some(1), Step, Lane::Ready);
        let has = |k: &Ticket, all: &[Ticket], a: Act| actions(k, all).contains(&a);
        let start = Act::Start("default");
        assert!(has(&plan, &[], start) && has(&step, &[], start));
        plan.working = true;
        assert!(!has(&plan, &[], start) && has(&plan, &[], Act::Pause));
        step.lane = Lane::Blocked;
        assert!(!has(&step, &[], start));
        step.status = TicketStatus::Running;
        step.lane = Lane::InProgress;
        assert_eq!(actions(&step, &[]), [Act::Stop]);
        let all = [plan.clone(), step.clone()];
        assert!(has(&plan, &all, Act::Stop));
        assert!(!has(&plan, &all, Act::Set("cancelled", "Cancel plan")));
        step.status = TicketStatus::NeedsYou;
        step.lane = Lane::NeedsYou;
        assert!(!has(&step, &[], Act::Continue), "no session to continue");
        assert!(has(&step, &[], start));
        step.blockers.push(pigeon_protocol::tickets::Blocker {
            id: 1,
            text: "key".into(),
            resolved: false,
        });
        assert!(!has(&step, &[], start));
        step.status = TicketStatus::Done;
        assert_eq!(actions(&step, &[]), [Act::Set("open", "Reopen")]);
    }

    #[test]
    fn cards_by_column() {
        use TicketKind::*;
        let mut all = vec![
            ticket(1, None, Plan, Lane::Ready),
            ticket(2, Some(1), Step, Lane::Done),
            ticket(3, Some(2), Substep, Lane::Done),
            ticket(4, Some(1), Step, Lane::Blocked),
            ticket(10, None, Plan, Lane::Done),
            ticket(11, Some(10), Step, Lane::Done),
        ];
        let ids = |c: &[(Lane, Vec<&Ticket>)]| -> Vec<(Lane, Vec<i64>)> {
            c.iter()
                .map(|(l, v)| (*l, v.iter().map(|t| t.id).collect()))
                .collect()
        };
        // Only steps are cards; main tickets and sub-steps aren't.
        assert_eq!(
            ids(&columns(&all, &[1])),
            [
                (Lane::Blocked, vec![4]),
                (Lane::Ready, vec![]),
                (Lane::InProgress, vec![]),
                (Lane::NeedsYou, vec![]),
                (Lane::Done, vec![2])
            ]
        );
        assert_eq!(columns(&all, &[1, 10])[4].1.len(), 2);
        assert_eq!(plans(&all, "/p", false).len(), 1);
        assert_eq!(plans(&all, "/p", true).len(), 2);
        assert!(plans(&all, "/other", true).is_empty());
        assert_eq!(progress(&all, 1), (1, 2));
        assert_eq!(stands(&all[0], &all), "1 of 2 steps done");
        all[3].lane = Lane::InProgress;
        assert_eq!(stands(&all[0], &all), "In progress · 1 of 2 steps done");
        all[3].status = TicketStatus::Cancelled;
        assert_eq!(progress(&all, 1), (2, 2));
    }
}
