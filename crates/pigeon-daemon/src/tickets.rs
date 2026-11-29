//! Tickets in the service: approving a plan, changing tickets by hand.

use anyhow::{Context, Result, anyhow, bail};
use pigeon_core::plan::PlanDraft;
use pigeon_protocol::kinds;
use pigeon_protocol::tickets::{ApprovePlan, Ticket, TicketStatus, TicketsChanged};
use serde_json::json;

use crate::Daemon;

impl Daemon {
    /// Tell every client that tickets under `root` changed.
    pub(crate) fn tickets_changed(&self, root: i64) {
        let project = self
            .0
            .tickets
            .get(root)
            .map(|t| t.project)
            .unwrap_or_default();
        self.0.bus.publish(
            kinds::TICKET_UPDATED,
            None,
            json!(TicketsChanged { project, root }),
        );
    }

    pub fn tickets(&self, project: Option<&str>) -> Result<Vec<Ticket>> {
        let project = project
            .map(Self::project_path)
            .transpose()?
            .map(|p| p.display().to_string());
        self.0.tickets.list(project.as_deref())
    }

    /// A ticket's whole tree, main ticket first.
    pub fn ticket_tree(&self, id: i64) -> Result<Vec<Ticket>> {
        let root = self.0.tickets.get(id)?.root;
        self.0.tickets.tree(root)
    }

    /// Create the tickets of a plan the user approved.
    pub fn approve_plan(&self, a: ApprovePlan) -> Result<Ticket> {
        let root = match &a.agent_id {
            Some(id) => self.approve_session_plan(id, &a)?,
            None => {
                let draft = a.draft.as_ref().context("the plan is missing")?;
                check(draft, &a)?;
                let project = a.project.as_deref().context("the project is missing")?;
                let project = Self::project_path(project)?;
                self.0
                    .tickets
                    .create(&project.display().to_string(), draft)?
            }
        };
        self.tickets_changed(root);
        self.0.tickets.get(root)
    }

    fn approve_session_plan(&self, id: &str, a: &ApprovePlan) -> Result<i64> {
        let (root, info) = {
            let mut agents = self.0.agents.lock().unwrap();
            let slot = agents
                .get_mut(id)
                .ok_or_else(|| anyhow!("no session with id {id}"))?;
            if slot.busy {
                bail!("the session is working; its plan may change. Wait for it or stop it first");
            }
            let draft = slot
                .info
                .plan
                .as_ref()
                .context("this session has no plan waiting for approval")?;
            check(draft, a)?;
            // Nothing runs, so the agent is free; taking it keeps it so.
            let mut agent = slot
                .agent
                .try_lock()
                .map_err(|_| anyhow!("the session is busy; try again in a moment"))?;
            let root = self
                .0
                .tickets
                .create(&slot.project.display().to_string(), draft)?;
            agent.plan_approved(&a.draft_id);
            drop(agent);
            slot.info.plan = None;
            (root, slot.info.clone())
        };
        self.0
            .bus
            .publish(kinds::AGENT_UPDATED, Some(id), serde_json::to_value(&info)?);
        Ok(root)
    }

    /// The user moves a ticket by hand.
    pub fn update_ticket(&self, id: i64, status: &str) -> Result<Ticket> {
        let status = TicketStatus::parse(status)
            .ok_or_else(|| anyhow!("unknown status {status} (open, done, cancelled)"))?;
        let root = self.0.tickets.set_status(id, status)?;
        self.tickets_changed(root);
        self.schedule();
        self.0.tickets.get(id)
    }

    pub fn resolve_blocker(&self, blocker: i64, resolved: bool) -> Result<()> {
        let root = self.0.tickets.resolve_blocker(blocker, resolved)?;
        self.tickets_changed(root);
        self.schedule();
        Ok(())
    }
}

/// Only what the user saw can be approved.
fn check(draft: &PlanDraft, a: &ApprovePlan) -> Result<()> {
    if draft.id != a.draft_id || draft.revision != a.revision {
        bail!("the plan has changed since you looked at it; check the new one");
    }
    Ok(())
}
