use std::collections::{HashMap, HashSet};

use crate::support::factory::{
    PlanDecision, PlannedItem, REPOSITORY_TAG_PREFIX, TicketContext, TrackerStatuses, WorkItem,
};

pub fn plan(backlog: &[WorkItem], statuses: &TrackerStatuses, repositories: &[String]) -> Vec<PlannedItem> {
    build(backlog, statuses, repositories, false)
}

/// Plans the leaves as one sequence where each branch is stacked on the previous one, so a dependency
/// on an earlier ticket of the sequence is already satisfied by the branch underneath. Each repository
/// has its own sequence, so only an earlier ticket of the same repository counts.
pub fn plan_stack(backlog: &[WorkItem], statuses: &TrackerStatuses, repositories: &[String]) -> Vec<PlannedItem> {
    build(backlog, statuses, repositories, true)
}

fn build(backlog: &[WorkItem], statuses: &TrackerStatuses, repositories: &[String], stacked: bool) -> Vec<PlannedItem> {
    let by_id: HashMap<&str, &WorkItem> = backlog.iter().map(|i| (i.task_id.as_str(), i)).collect();
    let parents: HashSet<&str> = backlog.iter().filter_map(|i| i.parent_id.as_deref()).collect();
    let leaves: Vec<&WorkItem> = backlog
        .iter()
        .filter(|item| !parents.contains(item.task_id.as_str()))
        .collect();
    let position: HashMap<&str, usize> = leaves
        .iter()
        .enumerate()
        .map(|(index, item)| (item.task_id.as_str(), index))
        .collect();

    let tickets: Vec<TicketContext> = leaves
        .iter()
        .map(|item| TicketContext {
            item: (*item).clone(),
            ancestors: ancestors(item, &by_id),
        })
        .collect();
    let homes: Vec<Option<String>> = tickets.iter().map(|t| t.repository_in(repositories)).collect();

    tickets
        .into_iter()
        .enumerate()
        .map(|(index, ticket)| {
            let stack = stacked.then_some(Stack {
                index,
                position: &position,
                homes: &homes,
            });
            classify(ticket, statuses, repositories, stack)
        })
        .collect()
}

struct Stack<'a> {
    index: usize,
    position: &'a HashMap<&'a str, usize>,
    homes: &'a [Option<String>],
}

impl Stack<'_> {
    /// Where the dependency sits in this ticket's own sequence: tickets of other repositories are not
    /// built underneath it.
    fn same_repository_position(&self, task_id: &str) -> Option<usize> {
        self.position
            .get(task_id)
            .copied()
            .filter(|p| self.homes[*p] == self.homes[self.index])
    }
}

fn classify(
    ticket: TicketContext,
    statuses: &TrackerStatuses,
    repositories: &[String],
    stack: Option<Stack>,
) -> PlannedItem {
    let item = &ticket.item;
    let requested = ticket.requested_repositories();
    let handled = [statuses.in_development.clone(), statuses.ready_for_review.clone()];

    let (decision, reason) = if matches(&item.status, &statuses.done) || matches(&item.status, &handled) {
        (
            PlanDecision::AlreadyHandled,
            Some(format!("Status atual: {}", item.status)),
        )
    } else if !matches(&item.status, &statuses.ready_for_development) {
        (
            PlanDecision::Blocked,
            Some(format!(
                "O status \"{}\" não indica que a tarefa está pronta para desenvolvimento",
                item.status
            )),
        )
    } else if requested.len() > 1 {
        (
            PlanDecision::Blocked,
            Some(format!(
                "A tarefa tem mais de uma etiqueta de repositório ({}). Deixe só uma",
                requested
                    .iter()
                    .map(|r| format!("{REPOSITORY_TAG_PREFIX}{r}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        )
    } else if let Some(unknown) = requested
        .first()
        .filter(|name| !repositories.is_empty() && !repositories.contains(name))
    {
        (
            PlanDecision::Blocked,
            Some(format!(
                "A etiqueta {REPOSITORY_TAG_PREFIX}{unknown} pede um repositório fora de FACTORY_REPOSITORY_PATH ({})",
                repositories.join(", ")
            )),
        )
    } else if item.acceptance_criteria.is_empty() {
        (
            PlanDecision::Blocked,
            Some("A tarefa não tem critérios de aceite".to_owned()),
        )
    } else if let Some(notes) = item
        .dependency_notes
        .as_deref()
        .filter(|_| item.depends_on.is_empty() && stack.is_none())
    {
        (
            PlanDecision::Blocked,
            Some(format!(
                "As dependências estão só no texto da descrição (\"{}\"). Registre-as como dependências no ClickUp para a automação respeitar a ordem",
                excerpt(notes)
            )),
        )
    } else if let Some(later) = stack.as_ref().and_then(|stack| {
        item.depends_on.iter().find(|d| {
            stack
                .same_repository_position(&d.task_id)
                .is_some_and(|p| p > stack.index)
        })
    }) {
        (
            PlanDecision::Blocked,
            Some(format!(
                "Depende de \"{}\", que vem depois na sequência. Reordene as subtarefas no ClickUp",
                later.name
            )),
        )
    } else {
        let below = |task_id: &str| {
            stack
                .as_ref()
                .is_some_and(|stack| stack.same_repository_position(task_id).is_some_and(|p| p < stack.index))
        };
        let pending: Vec<String> = item
            .depends_on
            .iter()
            .filter(|d| !matches(&d.status, &statuses.done) && !below(&d.task_id))
            .map(|d| format!("\"{}\" ({})", d.name, d.status))
            .collect();

        if pending.is_empty() {
            (PlanDecision::Ready, None)
        } else {
            (
                PlanDecision::WaitingDependencies,
                Some(format!("Aguarda {}", pending.join(", "))),
            )
        }
    };

    PlannedItem {
        ticket,
        decision,
        reason,
    }
}

fn ancestors(item: &WorkItem, by_id: &HashMap<&str, &WorkItem>) -> Vec<WorkItem> {
    let mut chain = Vec::new();
    let mut visited = HashSet::from([item.task_id.as_str()]);
    let mut parent_id = item.parent_id.as_deref();

    while let Some(id) = parent_id {
        if !visited.insert(id) {
            break;
        }
        let Some(parent) = by_id.get(id) else { break };
        chain.insert(0, (*parent).clone());
        parent_id = parent.parent_id.as_deref();
    }

    chain
}

fn excerpt(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
    match line.char_indices().nth(120) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line.to_owned(),
    }
}

pub(crate) fn matches(status: &str, candidates: &[String]) -> bool {
    candidates.iter().any(|c| c.trim().eq_ignore_ascii_case(status.trim()))
}
