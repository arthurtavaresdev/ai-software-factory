use std::path::PathBuf;

use app::services::clickup::{
    ClickUp, OpenTask, SprintList, TaskRef, acceptance_criteria, current_sprint, dependency_notes, nest, parse_task_ref,
};
use app::services::ports::WorkTracker;
use app::support::factory::TrackerUpdate;
use laravel::http::Method;
use laravel::http::client::{self, Request};
use laravel::testing::prelude::*;

const API: &str = "https://api.clickup.test/api/v2";

#[laravel::test]
fn task_refs_accept_links_custom_ids_and_bare_ids() {
    assert_eq!(
        parse_task_ref("https://app.clickup.com/t/86abc"),
        TaskRef {
            id: "86abc".to_owned(),
            team_id: None
        }
    );
    assert_eq!(
        parse_task_ref("https://app.clickup.com/t/9011/FEAT-12?x=1"),
        TaskRef {
            id: "FEAT-12".to_owned(),
            team_id: Some("9011".to_owned())
        }
    );
    assert_eq!(
        parse_task_ref(" 86abc "),
        TaskRef {
            id: "86abc".to_owned(),
            team_id: None
        }
    );
}

#[laravel::test]
fn acceptance_criteria_come_from_the_description_section_and_checklists() {
    let description = "Contexto\n\n## Critérios de aceite\n- [ ] Retorna 201\n* Valida CNPJ\n1. Respeita o tenant\n\n## Notas\n- não é critério";
    let checklists = vec![
        ("Acceptance criteria".to_owned(), vec!["Publica evento".to_owned()]),
        ("Outra lista".to_owned(), vec!["ignorar".to_owned()]),
    ];

    let criteria = acceptance_criteria(description, &checklists);

    assert_eq!(
        criteria,
        ["Retorna 201", "Valida CNPJ", "Respeita o tenant", "Publica evento"]
    );
}

#[laravel::test]
fn dependency_notes_come_from_the_dependencies_section() {
    let description = "## Objetivo\nAlgo\n\n## Dependências\nTickets 1, 2 e 3.\n\n## Outra\nfim";

    assert_eq!(dependency_notes(description).as_deref(), Some("Tickets 1, 2 e 3."));
    assert_eq!(dependency_notes("## Dependências\nNenhuma."), None);
    assert_eq!(dependency_notes("## Objetivo\nSem seção"), None);
}

#[laravel::test]
async fn the_backlog_loads_every_subtask_level_and_resolves_blockers(_app: Application) -> laravel::Result<()> {
    let http = client::fake().with("api.clickup.test/*", |request: &Request| {
        let url = request.url();
        let body = if url.contains("/task/epic?") {
            task("epic", None, "to do", "Objetivo do épico", &["db", "register"], &[])
        } else if url.contains("/task/db?") {
            task(
                "db",
                Some("epic"),
                "to do",
                "## Critérios de aceite\n- Migration aplica",
                &["db-index"],
                &[],
            )
        } else if url.contains("/task/db-index?") {
            task(
                "db-index",
                Some("db"),
                "to do",
                "## Acceptance criteria\n- Índice criado",
                &[],
                &[],
            )
        } else if url.contains("/task/register?") {
            task(
                "register",
                Some("epic"),
                "to do",
                "## Critérios de aceite\n- Retorna 201",
                &[],
                &["db", "external"],
            )
        } else if url.contains("/task/external?") {
            task("external", Some("outro"), "complete", "", &[], &[])
        } else {
            return client::response().status(404);
        };
        client::response().json(body)
    });
    let clickup = clickup(false);

    let backlog = clickup
        .load_backlog(vec!["https://app.clickup.com/t/epic".to_owned()])
        .await
        .unwrap();

    let ids: Vec<_> = backlog.iter().map(|i| i.task_id.as_str()).collect();
    assert_eq!(ids, ["epic", "db", "db-index", "register"]);
    let db_index = &backlog[2];
    assert_eq!(db_index.parent_id.as_deref(), Some("db"));
    assert_eq!(db_index.acceptance_criteria, ["Índice criado"]);
    let register = &backlog[3];
    let blockers: Vec<_> = register
        .depends_on
        .iter()
        .map(|d| (d.task_id.as_str(), d.status.as_str()))
        .collect();
    assert_eq!(blockers, [("db", "to do"), ("external", "complete")]);
    http.assert_sent(|r| r.has_header("authorization", "pk_test") && r.url().contains("include_subtasks=true"));
    http.assert_not_sent(|r| r.method() != Method::GET);

    Ok(())
}

#[laravel::test]
async fn a_subtask_alone_brings_its_ancestors_for_their_repository_tag(_app: Application) -> laravel::Result<()> {
    let http = client::fake().with("api.clickup.test/*", |request: &Request| {
        let url = request.url();
        let body = if url.contains("/task/epic?") {
            task("epic", None, "in development", "Objetivo do épico", &["db"], &[])
        } else if url.contains("/task/db?") {
            task("db", Some("epic"), "in development", "", &["db-index", "db-seed"], &[])
        } else if url.contains("/task/db-index?") {
            task(
                "db-index",
                Some("db"),
                "ready for development",
                "## Critérios de aceite\n- Índice criado",
                &[],
                &[],
            )
        } else {
            return client::response().status(404);
        };
        client::response().json(body)
    });

    let backlog = clickup(false)
        .load_backlog(vec!["https://app.clickup.com/t/db-index".to_owned()])
        .await
        .unwrap();

    let ids: Vec<_> = backlog
        .iter()
        .map(|i| (i.task_id.as_str(), i.parent_id.as_deref()))
        .collect();
    assert_eq!(ids, [("db-index", Some("db")), ("db", Some("epic")), ("epic", None)]);
    http.assert_not_sent(|r| r.url().contains("/task/db-seed"));

    Ok(())
}

#[laravel::test]
async fn custom_id_links_query_with_the_workspace_id(_app: Application) -> laravel::Result<()> {
    let http = client::fake().with(
        "api.clickup.test/*",
        client::response().json(task("abc", None, "to do", "", &[], &[])),
    );

    clickup(false)
        .load_backlog(vec!["https://app.clickup.com/t/9011/FEAT-12".to_owned()])
        .await
        .unwrap();

    http.assert_sent(|r| {
        r.url().contains("/task/FEAT-12?")
            && r.url().contains("custom_task_ids=true")
            && r.url().contains("team_id=9011")
    });

    Ok(())
}

#[laravel::test]
async fn updates_change_status_swap_tags_and_comment(_app: Application) -> laravel::Result<()> {
    let http = client::fake().with("api.clickup.test/*", |request: &Request| {
        if request.method() == Method::GET && request.url().contains("/space/") {
            client::response().json(json!({ "tags": [{ "name": "outra" }] }))
        } else if request.method() == Method::GET {
            let mut body = task("t1", None, "to do", "", &[], &[]);
            body["tags"] = json!([{ "name": "auto-dev" }, { "name": "manual" }]);
            client::response().json(body)
        } else {
            client::response().json(json!({}))
        }
    });

    clickup(true).update(update()).await.unwrap();

    http.assert_sent(|r| {
        r.method() == Method::PUT && r.url().ends_with("/task/t1") && r.data()["status"] == "pronto para revisão"
    });
    http.assert_sent(|r| {
        r.method() == Method::POST
            && r.url().ends_with("/space/space-1/tag")
            && r.data()["tag"]["name"] == "auto-review"
    });
    http.assert_sent(|r| r.method() == Method::POST && r.url().ends_with("/task/t1/tag/auto-review"));
    http.assert_sent(|r| r.method() == Method::DELETE && r.url().ends_with("/task/t1/tag/auto-dev"));
    http.assert_not_sent(|r| r.method() == Method::DELETE && r.url().ends_with("/tag/auto-blocked"));
    http.assert_sent(|r| {
        r.method() == Method::POST
            && r.url().ends_with("/task/t1/comment")
            && r.data()["comment_text"] == "Mudança pronta"
            && r.data()["notify_all"] == false
    });

    Ok(())
}

#[laravel::test]
async fn updates_are_only_recorded_locally_while_writes_are_disabled(_app: Application) -> laravel::Result<()> {
    let http = client::fake();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let artifacts = std::env::temp_dir().join(format!("factory-clickup-{}-{nanos}", std::process::id()));
    let clickup = ClickUp::new(API, "pk_test", false, artifacts.clone());

    clickup.update(update()).await.unwrap();

    http.assert_sent_count(0);
    let log = std::fs::read_to_string(artifacts.join("clickup/dry-run-updates.jsonl"))?;
    assert!(log.contains("pronto para revisão"), "{log}");
    std::fs::remove_dir_all(artifacts)?;

    Ok(())
}

fn clickup(writes: bool) -> ClickUp {
    ClickUp::new(API, "pk_test", writes, PathBuf::from("storage/app/factory-test"))
}

fn update() -> TrackerUpdate {
    TrackerUpdate {
        task_id: "t1".to_owned(),
        status: Some("pronto para revisão".to_owned()),
        add_tag: Some("auto-review".to_owned()),
        remove_tags: vec!["auto-dev".to_owned(), "auto-blocked".to_owned()],
        comment: "Mudança pronta".to_owned(),
        run_id: None,
    }
}

fn task(
    id: &str,
    parent: Option<&str>,
    status: &str,
    description: &str,
    subtasks: &[&str],
    blockers: &[&str],
) -> serde_json::Value {
    json!({
        "id": id,
        "custom_id": null,
        "name": format!("Tarefa {id}"),
        "text_content": description,
        "markdown_description": description,
        "status": { "status": status, "type": "custom" },
        "parent": parent,
        "tags": [],
        "checklists": [],
        "dependencies": blockers.iter().map(|b| json!({ "task_id": id, "depends_on": b, "type": 1 })).collect::<Vec<_>>(),
        "url": format!("https://app.clickup.com/t/{id}"),
        "space": { "id": "space-1" },
        "subtasks": subtasks.iter().map(|s| json!({ "id": s })).collect::<Vec<_>>(),
    })
}

#[laravel::test]
fn the_current_sprint_is_the_one_whose_dates_contain_now() {
    let sprint = |id: &str, start: Option<u64>, end: Option<u64>| SprintList {
        id: id.to_owned(),
        name: format!("Sprint {id}"),
        squad: "Squad Core".to_owned(),
        starts_at_ms: start,
        ends_at_ms: end,
    };
    let lists = [
        sprint("13", Some(100), Some(199)),
        sprint("14", Some(200), Some(299)),
        sprint("15", Some(300), Some(399)),
        sprint("backlog", None, None),
    ];

    assert_eq!(current_sprint(&lists, 250).map(|s| s.id.as_str()), Some("14"));
    assert_eq!(current_sprint(&lists, 299).map(|s| s.id.as_str()), Some("14"));
    assert_eq!(current_sprint(&lists, 300).map(|s| s.id.as_str()), Some("15"));
    assert!(current_sprint(&lists, 50).is_none());
}

#[laravel::test]
fn overlapping_sprints_pick_the_one_that_started_last() {
    let lists = [
        SprintList {
            id: "old".to_owned(),
            name: "Sprint antiga".to_owned(),
            squad: "Squad Front".to_owned(),
            starts_at_ms: Some(100),
            ends_at_ms: Some(500),
        },
        SprintList {
            id: "new".to_owned(),
            name: "Sprint nova".to_owned(),
            squad: "Squad Front".to_owned(),
            starts_at_ms: Some(300),
            ends_at_ms: Some(600),
        },
    ];

    assert_eq!(current_sprint(&lists, 400).map(|s| s.id.as_str()), Some("new"));
}

#[laravel::test]
fn a_listed_subtask_shows_only_inside_its_listed_parent() {
    let task = |id: &str, parent: Option<&str>, updated: u64| OpenTask {
        id: id.to_owned(),
        display_id: id.to_uppercase(),
        name: id.to_owned(),
        status: "ready for development".to_owned(),
        status_color: None,
        squad: None,
        list: None,
        url: format!("https://app.clickup.com/t/{id}"),
        repository: None,
        parent_id: parent.map(str::to_owned),
        updated_at: Some(updated),
        subtasks: Vec::new(),
    };

    let nested = nest(vec![
        task("parent", None, 1),
        task("child", Some("parent"), 5),
        task("orphan", Some("elsewhere"), 3),
    ]);

    let ids: Vec<_> = nested.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, ["orphan", "parent"]);
}
