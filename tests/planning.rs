use app::support::factory::{DependencyRef, PlanDecision, PlannedItem, TrackerStatuses, WorkItem};
use app::workflows::planning;

#[laravel::test]
fn ready_leaf_with_criteria_and_done_dependencies_is_ready() {
    let planned = plan_leaf(&[item("leaf").depends_on("Banco", "complete")]);

    assert_eq!(planned.decision, PlanDecision::Ready);
}

#[laravel::test]
fn parent_tasks_are_context_and_not_planned() {
    let plan = planning::plan(&[item("epic"), item("leaf").child_of("epic")], &statuses(), &[]);

    assert_eq!(plan.len(), 1);
    assert_eq!(plan[0].ticket.item.task_id, "leaf");
    assert_eq!(plan[0].ticket.ancestors[0].task_id, "epic");
}

#[laravel::test]
fn pending_dependency_makes_the_task_wait() {
    let planned = plan_leaf(&[item("leaf").depends_on("Banco", "to do")]);

    assert_eq!(planned.decision, PlanDecision::WaitingDependencies);
    assert!(planned.reason.unwrap().contains("Banco"));
}

#[laravel::test]
fn missing_acceptance_criteria_blocks_the_task() {
    let planned = plan_leaf(&[item("leaf").without_criteria()]);

    assert_eq!(planned.decision, PlanDecision::Blocked);
    assert!(planned.reason.unwrap().contains("critérios de aceite"));
}

#[laravel::test]
fn status_not_ready_for_development_blocks_the_task() {
    let planned = plan_leaf(&[item("leaf").with_status("backlog")]);

    assert_eq!(planned.decision, PlanDecision::Blocked);
}

#[laravel::test]
fn tasks_already_handled_are_skipped() {
    for status in ["complete", "Pronto para revisão", "em desenvolvimento"] {
        let planned = plan_leaf(&[item("leaf").with_status(status)]);

        assert_eq!(planned.decision, PlanDecision::AlreadyHandled, "status {status}");
    }
}

#[laravel::test]
fn dependencies_described_only_in_text_block_the_task() {
    let mut leaf = item("leaf");
    leaf.dependency_notes = Some("Tickets 1, 2 e 3.".to_owned());

    let planned = plan_leaf(&[leaf]);

    assert_eq!(planned.decision, PlanDecision::Blocked);
    assert!(
        planned
            .reason
            .unwrap()
            .contains("Registre-as como dependências no ClickUp")
    );
}

#[laravel::test]
fn registered_dependencies_take_precedence_over_text_notes() {
    let mut leaf = item("leaf").depends_on("Banco", "complete");
    leaf.dependency_notes = Some("Ticket 1.".to_owned());

    assert_eq!(plan_leaf(&[leaf]).decision, PlanDecision::Ready);
}

#[laravel::test]
fn in_a_stack_a_dependency_on_an_earlier_ticket_is_satisfied_by_the_branch_below() {
    let backlog = [item("a"), item("leaf").depends_on("A", "to do")];

    assert_eq!(
        decision_of(&planning::plan(&backlog, &statuses(), &[])),
        PlanDecision::WaitingDependencies
    );
    assert_eq!(
        decision_of(&planning::plan_stack(&backlog, &statuses(), &[])),
        PlanDecision::Ready
    );
}

#[laravel::test]
fn in_a_stack_a_dependency_on_a_later_ticket_blocks() {
    let backlog = [item("leaf").depends_on("B", "to do"), item("b")];

    let plan = planning::plan_stack(&backlog, &statuses(), &[]);

    assert_eq!(decision_of(&plan), PlanDecision::Blocked);
    assert!(plan[0].reason.as_deref().unwrap().contains("vem depois na sequência"));
}

#[laravel::test]
fn in_a_stack_text_dependencies_are_covered_by_the_order() {
    let mut leaf = item("leaf");
    leaf.dependency_notes = Some("Tickets 1, 2 e 3.".to_owned());

    assert_eq!(
        decision_of(&planning::plan_stack(&[item("a"), leaf], &statuses(), &[])),
        PlanDecision::Ready
    );
}

#[laravel::test]
fn in_a_stack_an_external_pending_dependency_still_waits() {
    let backlog = [item("a"), item("leaf").depends_on("Externa", "to do")];

    assert_eq!(
        decision_of(&planning::plan_stack(&backlog, &statuses(), &[])),
        PlanDecision::WaitingDependencies
    );
}

#[laravel::test]
fn a_repository_tag_outside_the_configured_ones_blocks() {
    let planned = planning::plan(&[item("leaf").tagged("repo:other")], &statuses(), &repositories()).remove(0);

    assert_eq!(planned.decision, PlanDecision::Blocked);
    assert!(planned.reason.unwrap().contains("repo:other"));
}

#[laravel::test]
fn two_repository_tags_block() {
    let leaf = item("leaf").tagged("repo:advance").tagged("repo:financial");

    let planned = planning::plan(&[leaf], &statuses(), &repositories()).remove(0);

    assert_eq!(planned.decision, PlanDecision::Blocked);
    assert!(planned.reason.unwrap().contains("mais de uma etiqueta"));
}

#[laravel::test]
fn without_configured_repositories_the_tag_is_not_checked() {
    assert_eq!(
        plan_leaf(&[item("leaf").tagged("repo:other")]).decision,
        PlanDecision::Ready
    );
}

#[laravel::test]
fn a_subtask_takes_the_repository_of_the_nearest_tagged_ancestor() {
    let backlog = [
        item("epic").tagged("repo:advance"),
        item("story").child_of("epic").tagged("Repo:Financial"),
        item("leaf").child_of("story"),
    ];

    let plan = planning::plan(&backlog, &statuses(), &repositories());

    assert_eq!(
        plan[0].ticket.repository_in(&repositories()).as_deref(),
        Some("financial")
    );
    assert_eq!(plan[0].decision, PlanDecision::Ready);
}

#[laravel::test]
fn an_untagged_ticket_goes_to_the_first_repository() {
    let plan = planning::plan(&[item("leaf")], &statuses(), &repositories());

    assert_eq!(
        plan[0].ticket.repository_in(&repositories()).as_deref(),
        Some("advance")
    );
}

#[laravel::test]
fn in_a_stack_an_earlier_ticket_of_another_repository_does_not_satisfy_a_dependency() {
    let backlog = [
        item("a").tagged("repo:financial"),
        item("leaf").depends_on("A", "to do"),
    ];

    assert_eq!(
        decision_of(&planning::plan_stack(&backlog, &statuses(), &repositories())),
        PlanDecision::WaitingDependencies
    );
}

#[laravel::test]
fn in_a_stack_a_later_ticket_of_another_repository_only_makes_the_dependency_wait() {
    let backlog = [
        item("leaf").depends_on("B", "to do"),
        item("b").tagged("repo:financial"),
    ];

    assert_eq!(
        decision_of(&planning::plan_stack(&backlog, &statuses(), &repositories())),
        PlanDecision::WaitingDependencies
    );
}

#[laravel::test]
fn branch_names_are_derived_from_the_ticket_id() {
    let mut ticket = item("86abc");
    assert_eq!(ticket.branch_name(), "auto/86abc");

    ticket.custom_id = Some("FEAT-123".to_owned());
    assert_eq!(ticket.branch_name(), "auto/feat-123");
}

fn repositories() -> Vec<String> {
    vec!["advance".to_owned(), "financial".to_owned()]
}

fn decision_of(plan: &[PlannedItem]) -> PlanDecision {
    plan.iter().find(|p| p.ticket.item.task_id == "leaf").unwrap().decision
}

fn plan_leaf(items: &[WorkItem]) -> PlannedItem {
    planning::plan(items, &statuses(), &[])
        .into_iter()
        .find(|p| p.ticket.item.task_id == "leaf")
        .unwrap()
}

fn statuses() -> TrackerStatuses {
    TrackerStatuses {
        ready_for_development: vec!["to do".to_owned()],
        done: vec!["complete".to_owned()],
        in_development: "em desenvolvimento".to_owned(),
        ready_for_review: "pronto para revisão".to_owned(),
        blocked: None,
        in_development_tag: "auto-dev".to_owned(),
        ready_for_review_tag: "auto-review".to_owned(),
        blocked_tag: "auto-blocked".to_owned(),
    }
}

fn item(id: &str) -> WorkItem {
    WorkItem {
        task_id: id.to_owned(),
        custom_id: None,
        name: format!("Tarefa {id}"),
        url: format!("https://app.clickup.com/t/{id}"),
        status: "to do".to_owned(),
        parent_id: None,
        description: String::new(),
        acceptance_criteria: vec!["critério".to_owned()],
        depends_on: Vec::new(),
        tags: Vec::new(),
        dependency_notes: None,
    }
}

trait WorkItemExt {
    fn child_of(self, parent: &str) -> Self;
    fn depends_on(self, name: &str, status: &str) -> Self;
    fn with_status(self, status: &str) -> Self;
    fn without_criteria(self) -> Self;
    fn tagged(self, tag: &str) -> Self;
}

impl WorkItemExt for WorkItem {
    fn child_of(mut self, parent: &str) -> Self {
        self.parent_id = Some(parent.to_owned());
        self
    }

    fn depends_on(mut self, name: &str, status: &str) -> Self {
        self.depends_on.push(DependencyRef {
            task_id: name.to_lowercase(),
            name: name.to_owned(),
            status: status.to_owned(),
        });
        self
    }

    fn with_status(mut self, status: &str) -> Self {
        self.status = status.to_owned();
        self
    }

    fn without_criteria(mut self) -> Self {
        self.acceptance_criteria.clear();
        self
    }

    fn tagged(mut self, tag: &str) -> Self {
        self.tags.push(tag.to_owned());
        self
    }
}
