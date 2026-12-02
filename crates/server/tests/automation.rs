//! Automation packages over HTTP (step 2.3 part 2.3a-1): the rule-set CRUD with the zip
//! round trip (AUT-001, AUT-030), the system automation user (AUT-016), attach and the
//! per-project toggles (AUT-020), the auto-attach flag's right (AUT-021), the delete rights
//! over every attached project (AUT-028) and the ACC-043 rights themselves.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::io::Write;

use axum::http::{Method, StatusCode, header};
use prostor_server::throttle::Throttle;
use serde_json::{Value, json};

use common::*;

/// A user and their session, with the ids the tests need.
struct Person {
    cookie: String,
    id: i64,
}

/// Creates a user and signs them in.
async fn person(node: &Node, admin: &str, username: &str, full_name: &str) -> Person {
    let created = node
        .call(
            Method::POST,
            "/api/v1/users",
            Some(admin),
            Some(json!({
                "full_name": full_name,
                "username": username,
                "email": format!("{username}@example.com"),
                "password": format!("{username} password"),
            })),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let id = created.body["id"].as_i64().unwrap();
    let signed_in = node
        .call(
            Method::POST,
            "/api/v1/session",
            None,
            Some(json!({ "login": username, "password": format!("{username} password") })),
        )
        .await;
    Person {
        cookie: signed_in.session_cookie().unwrap(),
        id,
    }
}

/// Gives a user a predefined role in a project.
async fn give_role(node: &Node, admin: &str, person: &Person, role: &str, project: i64) {
    let roles = node
        .call(Method::GET, "/api/v1/roles", Some(admin), None)
        .await;
    let role_id = roles.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["builtin"].as_str() == Some(role))
        .and_then(|item| item["id"].as_i64())
        .unwrap_or_else(|| panic!("the {role} role is missing"));
    let assigned = node
        .call(
            Method::POST,
            "/api/v1/role-assignments",
            Some(admin),
            Some(json!({ "role_id": role_id, "user_id": person.id, "projects": [project] })),
        )
        .await;
    assert_eq!(assigned.status, StatusCode::CREATED, "{}", assigned.body);
}

/// A set with one on-change module and one helper, created by the administrator.
async fn set_with_modules(node: &Node, admin: &str, machine_name: &str) -> i64 {
    let created = node
        .call(
            Method::POST,
            "/api/v1/rule-sets",
            Some(admin),
            Some(json!({ "machine_name": machine_name, "title": "Triage Guard" })),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let id = created.body["id"].as_i64().unwrap();
    for (name, kind, text) in [
        (
            "notify",
            "on-change",
            "import { onChange } from 'prostor';\nexport default onChange({ title: 'Notify', run(ctx) {} });",
        ),
        ("util", "helper", "export function tag(n) { return n }"),
    ] {
        let saved = node
            .call(
                Method::PUT,
                &format!("/api/v1/rule-sets/{id}/modules/{name}"),
                Some(admin),
                Some(json!({ "kind": kind, "text": text })),
            )
            .await;
        assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
    }
    id
}

/// The module names of a set in the project tab, with their state.
async fn tab_modules(node: &Node, credential: &str, project: i64) -> Vec<Value> {
    let tab = node
        .call(
            Method::GET,
            &format!("/api/v1/projects/{project}/rule-sets"),
            Some(credential),
            None,
        )
        .await;
    assert_eq!(tab.status, StatusCode::OK, "{}", tab.body);
    tab.body["items"][0]["modules"].as_array().unwrap().clone()
}

/// A multipart body with one file field.
fn multipart(
    boundary: &str,
    field: &str,
    filename: &str,
    content_type: &str,
    bytes: &[u8],
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        format!(
            "Content-Disposition: form-data; name=\"{field}\"; filename=\"{filename}\"\r\n\
             Content-Type: {content_type}\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

#[tokio::test(flavor = "multi_thread")]
async fn aut_001_aut_030_rule_sets_crud_and_the_zip_round_trip_over_http() {
    let node = Node::start(Throttle::default()).await;
    let admin = node.set_up().await;
    let stranger = person(&node, &admin, "dana", "Dana Doe").await;

    // AUT-001: a named package; creating one is a low-level admin act (ACC-043).
    let denied = node
        .call(
            Method::POST,
            "/api/v1/rule-sets",
            Some(&stranger.cookie),
            Some(json!({ "machine_name": "nope", "title": "Nope" })),
        )
        .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN, "{}", denied.body);
    assert_eq!(denied.body["code"], "forbidden");

    let bad_name = node
        .call(
            Method::POST,
            "/api/v1/rule-sets",
            Some(&admin),
            Some(json!({ "machine_name": "Triage Guard", "title": "Triage Guard" })),
        )
        .await;
    assert_eq!(
        bad_name.status,
        StatusCode::BAD_REQUEST,
        "{}",
        bad_name.body
    );

    let id = set_with_modules(&node, &admin, "triage-guard").await;

    // The set inlines its modules; a set with a rule can attach (AUT-001).
    let found = node
        .call(
            Method::GET,
            &format!("/api/v1/rule-sets/{id}"),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(found.status, StatusCode::OK, "{}", found.body);
    let modules = found.body["modules"].as_array().unwrap().clone();
    assert_eq!(modules.len(), 2);
    assert_eq!(modules[0]["name"], "notify");
    assert_eq!(modules[0]["kind"], "on-change");
    assert_eq!(
        modules[0]["text"],
        "import { onChange } from 'prostor';\nexport default onChange({ title: 'Notify', run(ctx) {} });"
    );
    assert_eq!(found.body["built_in"], false);
    assert_eq!(found.body["can_update"], true);

    // A second set of the same machine name is refused with `taken`.
    let taken = node
        .call(
            Method::POST,
            "/api/v1/rule-sets",
            Some(&admin),
            Some(json!({ "machine_name": "triage-guard", "title": "Another" })),
        )
        .await;
    assert_eq!(taken.status, StatusCode::BAD_REQUEST);
    assert_eq!(taken.body["fields"][0]["path"], "machine_name");
    assert_eq!(taken.body["fields"][0]["code"], "taken");

    // The title changes; nothing else does.
    let patched = node
        .call(
            Method::PATCH,
            &format!("/api/v1/rule-sets/{id}"),
            Some(&admin),
            Some(json!({ "title": "Triage Guard II" })),
        )
        .await;
    assert_eq!(patched.status, StatusCode::OK, "{}", patched.body);
    assert_eq!(patched.body["title"], "Triage Guard II");
    assert_eq!(patched.body["modules"].as_array().unwrap().len(), 2);

    // AUT-030: the export is a zip; importing it again replaces the set of the same name.
    let (status, headers, bytes) = node
        .raw(
            Method::GET,
            &format!("/api/v1/rule-sets/{id}/export"),
            Some(&admin),
            &[],
            Vec::new(),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("application/zip")
    );
    assert!(bytes.starts_with(b"PK"));
    let imported = node
        .raw(
            Method::POST,
            "/api/v1/rule-sets/import",
            Some(&admin),
            &[(
                header::CONTENT_TYPE,
                "multipart/form-data; boundary=prostor-test",
            )],
            multipart(
                "prostor-test",
                "archive",
                "triage-guard.zip",
                "application/zip",
                &bytes,
            ),
        )
        .await;
    assert_eq!(
        imported.0,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&imported.2)
    );
    let body: Value = serde_json::from_slice(&imported.2).unwrap();
    assert_eq!(body["id"], id);
    assert_eq!(body["machine_name"], "triage-guard");
    assert_eq!(body["modules"].as_array().unwrap().len(), 2);

    // A module over the cap refuses the whole import with `aut_package_too_large`.
    let big = "x".repeat(512 * 1024 + 1);
    let manifest = "{\"format\":1,\"machine_name\":\"huge\",\"title\":\"Huge\",\"modules\":\
         [{\"name\":\"big\",\"kind\":\"helper\",\"file\":\"modules/big.helper\"}]}"
        .to_string();
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("manifest.json", options).unwrap();
    zip.write_all(manifest.as_bytes()).unwrap();
    zip.start_file("modules/big.helper", options).unwrap();
    zip.write_all(big.as_bytes()).unwrap();
    let over = zip.finish().unwrap().into_inner();
    let refused = node
        .raw(
            Method::POST,
            "/api/v1/rule-sets/import",
            Some(&admin),
            &[(
                header::CONTENT_TYPE,
                "multipart/form-data; boundary=prostor-test",
            )],
            multipart(
                "prostor-test",
                "archive",
                "huge.zip",
                "application/zip",
                &over,
            ),
        )
        .await;
    assert_eq!(refused.0, StatusCode::PAYLOAD_TOO_LARGE);
    let body: Value = serde_json::from_slice(&refused.2).unwrap();
    assert_eq!(body["code"], "aut_package_too_large");

    // A set with no rule module cannot attach (AUT-001).
    let empty = node
        .call(
            Method::POST,
            "/api/v1/rule-sets",
            Some(&admin),
            Some(json!({ "machine_name": "helpers-only", "title": "Helpers" })),
        )
        .await;
    let empty_id = empty.body["id"].as_i64().unwrap();
    let web = node
        .call(
            Method::POST,
            "/api/v1/projects",
            Some(&admin),
            Some(json!({ "template": "blank", "name": "Web", "key": "WEB" })),
        )
        .await;
    let web_id = web.body["id"].as_i64().unwrap();
    let attach = node
        .call(
            Method::POST,
            &format!("/api/v1/rule-sets/{empty_id}/projects"),
            Some(&admin),
            Some(json!({ "project": web_id })),
        )
        .await;
    assert_eq!(attach.status, StatusCode::CONFLICT, "{}", attach.body);
}

#[tokio::test(flavor = "multi_thread")]
async fn aut_016_the_system_automation_user_over_http() {
    let node = Node::start(Throttle::default()).await;
    let admin = node.set_up().await;

    // The account exists, holds the system administrator role and is hidden from every list.
    let row: Option<(i64,)> = sqlx::query_as(
        "select u.id from users u
         join role_assignments a on a.user_id = u.id
         join roles r on r.id = a.role_id
         where u.builtin = 'automation' and u.deleted_at is null and r.builtin = 'system_admin'",
    )
    .fetch_optional(&node.state.db)
    .await
    .unwrap();
    let automation = row
        .expect("the automation account exists with full rights")
        .0;

    let directory = node
        .call(Method::GET, "/api/v1/users", Some(&admin), None)
        .await;
    assert_eq!(directory.status, StatusCode::OK, "{}", directory.body);
    let names: Vec<&str> = directory.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|account| account["username"].as_str().unwrap())
        .collect();
    assert!(
        !names.contains(&"automation"),
        "hidden from the directory: {names:?}"
    );

    // Not editable, not disableable, not deletable — its permissions are not a choice.
    let (admin_id,): (i64,) = sqlx::query_as("select id from users where builtin = 'admin'")
        .fetch_one(&node.state.db)
        .await
        .unwrap();
    let (version,): (i64,) = sqlx::query_as("select version from users where id = $1")
        .bind(automation)
        .fetch_one(&node.state.db)
        .await
        .unwrap();
    for (method, path, body) in [
        (
            Method::PATCH,
            format!("/api/v1/users/{automation}"),
            json!({ "full_name": "Renamed", "version": version }),
        ),
        (
            Method::POST,
            "/api/v1/users/disable".to_owned(),
            json!({ "users": [automation], "reason": "", "label": "disabled" }),
        ),
        (
            Method::POST,
            "/api/v1/users/delete".to_owned(),
            json!({ "users": [automation], "replacement": admin_id }),
        ),
    ] {
        let answer = node
            .call(method.clone(), &path, Some(&admin), Some(body))
            .await;
        assert_eq!(
            answer.status,
            StatusCode::CONFLICT,
            "{} {} {}",
            method,
            path,
            answer.body
        );
    }

    // It cannot stand in for the last administrator (D-025).
    let self_disable = node
        .call(
            Method::POST,
            "/api/v1/users/disable",
            Some(&admin),
            Some(json!({ "users": [admin_id], "reason": "left", "label": "disabled" })),
        )
        .await;
    assert_eq!(self_disable.status, StatusCode::CONFLICT);
}

#[tokio::test(flavor = "multi_thread")]
async fn aut_020_attach_detach_and_the_per_project_toggles_over_http() {
    let node = Node::start(Throttle::default()).await;
    let admin = node.set_up().await;
    let dana = person(&node, &admin, "dana", "Dana Doe").await;
    let web = node
        .call(
            Method::POST,
            "/api/v1/projects",
            Some(&admin),
            Some(json!({ "template": "blank", "name": "Web", "key": "WEB" })),
        )
        .await;
    let web_id = web.body["id"].as_i64().unwrap();
    let app = node
        .call(
            Method::POST,
            "/api/v1/projects",
            Some(&admin),
            Some(json!({ "template": "blank", "name": "App", "key": "APP" })),
        )
        .await;
    let app_id = app.body["id"].as_i64().unwrap();
    give_role(&node, &admin, &dana, "project_admin", web_id).await;
    let id = set_with_modules(&node, &admin, "triage-guard").await;

    // Attaching is the project's choice: `project.update` there (ACC-043).
    let stranger = person(&node, &admin, "eve", "Eve Doe").await;
    give_role(&node, &admin, &stranger, "project_member", web_id).await;
    let denied = node
        .call(
            Method::POST,
            &format!("/api/v1/rule-sets/{id}/projects"),
            Some(&stranger.cookie),
            Some(json!({ "project": web_id })),
        )
        .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN, "{}", denied.body);

    let attached = node
        .call(
            Method::POST,
            &format!("/api/v1/rule-sets/{id}/projects"),
            Some(&dana.cookie),
            Some(json!({ "project": web_id })),
        )
        .await;
    assert_eq!(attached.status, StatusCode::NO_CONTENT, "{}", attached.body);

    // Attach enables all the set's modules for that project (AUT-020).
    let modules = tab_modules(&node, &dana.cookie, web_id).await;
    assert_eq!(modules.len(), 2);
    assert!(modules.iter().all(|module| module["enabled"] == true));

    // The per-rule toggle is local: off in Web, untouched in App.
    let toggled = node
        .call(
            Method::PATCH,
            &format!("/api/v1/rule-sets/{id}/projects/{web_id}"),
            Some(&dana.cookie),
            Some(json!({ "module": "notify", "enabled": false })),
        )
        .await;
    assert_eq!(toggled.status, StatusCode::NO_CONTENT, "{}", toggled.body);
    let modules = tab_modules(&node, &dana.cookie, web_id).await;
    assert_eq!(modules[0]["name"], "notify");
    assert_eq!(modules[0]["enabled"], false);
    assert_eq!(modules[1]["enabled"], true);

    let admin_attach = node
        .call(
            Method::POST,
            &format!("/api/v1/rule-sets/{id}/projects"),
            Some(&admin),
            Some(json!({ "project": app_id })),
        )
        .await;
    assert_eq!(admin_attach.status, StatusCode::NO_CONTENT);
    let app_modules = tab_modules(&node, &admin, app_id).await;
    assert!(app_modules.iter().all(|module| module["enabled"] == true));

    // Dana cannot change App's state: she sees App as a member, but `project.update` is per
    // project.
    give_role(&node, &admin, &dana, "project_member", app_id).await;
    let denied = node
        .call(
            Method::PATCH,
            &format!("/api/v1/rule-sets/{id}/projects/{app_id}"),
            Some(&dana.cookie),
            Some(json!({ "module": "notify", "enabled": false })),
        )
        .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN, "{}", denied.body);

    // The on-change order is stored as a dense rank; helpers take no order (AUT-026).
    let ordered = node
        .call(
            Method::PATCH,
            &format!("/api/v1/rule-sets/{id}/projects/{web_id}"),
            Some(&dana.cookie),
            Some(json!({ "order": ["notify"] })),
        )
        .await;
    assert_eq!(ordered.status, StatusCode::NO_CONTENT, "{}", ordered.body);
    let modules = tab_modules(&node, &dana.cookie, web_id).await;
    let notify = modules.iter().find(|m| m["name"] == "notify").unwrap();
    assert_eq!(notify["position"], 0);
    let helper = modules.iter().find(|m| m["name"] == "util").unwrap();
    assert_eq!(helper["position"], Value::Null);

    // An order that leaves an on-change module out is refused.
    let denied = node
        .call(
            Method::PATCH,
            &format!("/api/v1/rule-sets/{id}/projects/{web_id}"),
            Some(&dana.cookie),
            Some(json!({ "order": [] })),
        )
        .await;
    assert_eq!(denied.status, StatusCode::CONFLICT, "{}", denied.body);

    // Detach removes the set with its per-project state; attaching again enables it anew.
    let detached = node
        .call(
            Method::DELETE,
            &format!("/api/v1/rule-sets/{id}/projects/{web_id}"),
            Some(&dana.cookie),
            None,
        )
        .await;
    assert_eq!(detached.status, StatusCode::NO_CONTENT, "{}", detached.body);
    let tab = node
        .call(
            Method::GET,
            &format!("/api/v1/projects/{web_id}/rule-sets"),
            Some(&dana.cookie),
            None,
        )
        .await;
    assert_eq!(tab.body["items"].as_array().unwrap().len(), 0);

    let reattached = node
        .call(
            Method::POST,
            &format!("/api/v1/rule-sets/{id}/projects"),
            Some(&dana.cookie),
            Some(json!({ "project": web_id })),
        )
        .await;
    assert_eq!(reattached.status, StatusCode::NO_CONTENT);
    let modules = tab_modules(&node, &dana.cookie, web_id).await;
    assert!(modules.iter().all(|module| module["enabled"] == true));
}

#[tokio::test(flavor = "multi_thread")]
async fn aut_021_the_auto_attach_flag_needs_low_level_rights_over_http() {
    let node = Node::start(Throttle::default()).await;
    let admin = node.set_up().await;
    let dana = person(&node, &admin, "dana", "Dana Doe").await;
    let web = node
        .call(
            Method::POST,
            "/api/v1/projects",
            Some(&admin),
            Some(json!({ "template": "blank", "name": "Web", "key": "WEB" })),
        )
        .await;
    let web_id = web.body["id"].as_i64().unwrap();
    give_role(&node, &admin, &dana, "project_admin", web_id).await;
    let id = set_with_modules(&node, &admin, "triage-guard").await;
    let attached = node
        .call(
            Method::POST,
            &format!("/api/v1/rule-sets/{id}/projects"),
            Some(&admin),
            Some(json!({ "project": web_id })),
        )
        .await;
    assert_eq!(attached.status, StatusCode::NO_CONTENT);

    // A project administrator edits the set (ACC-043) but cannot flag it for every new project.
    let denied = node
        .call(
            Method::PATCH,
            &format!("/api/v1/rule-sets/{id}"),
            Some(&dana.cookie),
            Some(json!({ "auto_attach": true })),
        )
        .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN, "{}", denied.body);

    let flagged = node
        .call(
            Method::PATCH,
            &format!("/api/v1/rule-sets/{id}"),
            Some(&admin),
            Some(json!({ "auto_attach": true })),
        )
        .await;
    assert_eq!(flagged.status, StatusCode::OK, "{}", flagged.body);
    assert_eq!(flagged.body["auto_attach"], true);

    // The badge of AUT-021 is the flag itself in the list answer.
    let listed = node
        .call(Method::GET, "/api/v1/rule-sets", Some(&admin), None)
        .await;
    let item = listed.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|set| set["id"] == id)
        .unwrap();
    assert_eq!(item["auto_attach"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn aut_028_delete_needs_rights_in_every_attached_project_over_http() {
    let node = Node::start(Throttle::default()).await;
    let admin = node.set_up().await;
    let dana = person(&node, &admin, "dana", "Dana Doe").await;
    let web = node
        .call(
            Method::POST,
            "/api/v1/projects",
            Some(&admin),
            Some(json!({ "template": "blank", "name": "Web", "key": "WEB" })),
        )
        .await;
    let web_id = web.body["id"].as_i64().unwrap();
    let app = node
        .call(
            Method::POST,
            "/api/v1/projects",
            Some(&admin),
            Some(json!({ "template": "blank", "name": "App", "key": "APP" })),
        )
        .await;
    let app_id = app.body["id"].as_i64().unwrap();
    give_role(&node, &admin, &dana, "project_admin", web_id).await;
    let id = set_with_modules(&node, &admin, "triage-guard").await;
    for project in [web_id, app_id] {
        let attached = node
            .call(
                Method::POST,
                &format!("/api/v1/rule-sets/{id}/projects"),
                Some(&admin),
                Some(json!({ "project": project })),
            )
            .await;
        assert_eq!(attached.status, StatusCode::NO_CONTENT);
    }

    // Dana manages Web only: a delete that would take the rules from App too is refused.
    let module = node
        .call(
            Method::DELETE,
            &format!("/api/v1/rule-sets/{id}/modules/notify"),
            Some(&dana.cookie),
            None,
        )
        .await;
    assert_eq!(module.status, StatusCode::FORBIDDEN, "{}", module.body);
    let set = node
        .call(
            Method::DELETE,
            &format!("/api/v1/rule-sets/{id}"),
            Some(&dana.cookie),
            None,
        )
        .await;
    assert_eq!(set.status, StatusCode::FORBIDDEN, "{}", set.body);

    // Detaching App first opens the way; the module then leaves every project at once.
    let detached = node
        .call(
            Method::DELETE,
            &format!("/api/v1/rule-sets/{id}/projects/{app_id}"),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(detached.status, StatusCode::NO_CONTENT);
    let module = node
        .call(
            Method::DELETE,
            &format!("/api/v1/rule-sets/{id}/modules/notify"),
            Some(&dana.cookie),
            None,
        )
        .await;
    assert_eq!(module.status, StatusCode::NO_CONTENT, "{}", module.body);
    let found = node
        .call(
            Method::GET,
            &format!("/api/v1/rule-sets/{id}"),
            Some(&admin),
            None,
        )
        .await;
    let names: Vec<&str> = found.body["modules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|module| module["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["util"]);
    let gone: (i64,) = sqlx::query_as(
        "select count(*) from rule_module_projects mp
         join rule_modules m on m.id = mp.module_id
         where m.rule_set_id = $1 and m.name = 'notify'",
    )
    .bind(id)
    .fetch_one(&node.state.db)
    .await
    .unwrap();
    assert_eq!(gone.0, 0, "the deleted rule is gone from all projects");

    // The whole set goes the same way, per-project state with it.
    let deleted = node
        .call(
            Method::DELETE,
            &format!("/api/v1/rule-sets/{id}"),
            Some(&dana.cookie),
            None,
        )
        .await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.body);
    let missing = node
        .call(
            Method::GET,
            &format!("/api/v1/rule-sets/{id}"),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn acc_043_the_automation_content_rights_over_http() {
    let node = Node::start(Throttle::default()).await;
    let admin = node.set_up().await;
    let dana = person(&node, &admin, "dana", "Dana Doe").await;
    let web = node
        .call(
            Method::POST,
            "/api/v1/projects",
            Some(&admin),
            Some(json!({ "template": "blank", "name": "Web", "key": "WEB" })),
        )
        .await;
    let web_id = web.body["id"].as_i64().unwrap();
    give_role(&node, &admin, &dana, "project_admin", web_id).await;

    let attached = set_with_modules(&node, &admin, "triage-guard").await;
    let global = node
        .call(
            Method::POST,
            "/api/v1/rule-sets",
            Some(&admin),
            Some(json!({ "machine_name": "standalone", "title": "Standalone" })),
        )
        .await;
    let global_id = global.body["id"].as_i64().unwrap();
    let put = node
        .call(
            Method::POST,
            &format!("/api/v1/rule-sets/{attached}/projects"),
            Some(&admin),
            Some(json!({ "project": web_id })),
        )
        .await;
    assert_eq!(put.status, StatusCode::NO_CONTENT);

    // Read: `automation.read` in one attached project shows the attached set, nothing more.
    let listed = node
        .call(Method::GET, "/api/v1/rule-sets", Some(&dana.cookie), None)
        .await;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
    let ids: Vec<i64> = listed.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|set| set["id"].as_i64().unwrap())
        .collect();
    assert_eq!(
        ids,
        [attached],
        "the attached set only, not the unattached one"
    );
    assert_eq!(listed.body["items"][0]["can_update"], true);

    let hidden = node
        .call(
            Method::GET,
            &format!("/api/v1/rule-sets/{global_id}"),
            Some(&dana.cookie),
            None,
        )
        .await;
    assert_eq!(
        hidden.status,
        StatusCode::NOT_FOUND,
        "an unattached set is system-only"
    );

    // A project member without the automation rights sees none of it.
    let member = person(&node, &admin, "finn", "Finn Doe").await;
    give_role(&node, &admin, &member, "project_member", web_id).await;
    let none = node
        .call(Method::GET, "/api/v1/rule-sets", Some(&member.cookie), None)
        .await;
    assert_eq!(none.body["items"].as_array().unwrap().len(), 0);
    let denied = node
        .call(
            Method::GET,
            &format!("/api/v1/rule-sets/{attached}"),
            Some(&member.cookie),
            None,
        )
        .await;
    assert_eq!(denied.status, StatusCode::NOT_FOUND);

    // Update: holding it in every active attached project lets Dana edit (AUT-028's other half).
    let edited = node
        .call(
            Method::PATCH,
            &format!("/api/v1/rule-sets/{attached}"),
            Some(&dana.cookie),
            Some(json!({ "title": "Dana's Edit" })),
        )
        .await;
    assert_eq!(edited.status, StatusCode::OK, "{}", edited.body);

    // Read-only automation content answers the read but not the change.
    let viewer_role = node
        .call(
            Method::POST,
            "/api/v1/roles",
            Some(&admin),
            Some(json!({ "name": "Rule watchers", "permissions": ["automation.read"] })),
        )
        .await;
    assert_eq!(
        viewer_role.status,
        StatusCode::CREATED,
        "{}",
        viewer_role.body
    );
    let role_id = viewer_role.body["id"].as_i64().unwrap();
    let assignment = node
        .call(
            Method::POST,
            "/api/v1/role-assignments",
            Some(&admin),
            Some(json!({ "role_id": role_id, "user_id": member.id, "projects": [web_id] })),
        )
        .await;
    assert_eq!(
        assignment.status,
        StatusCode::CREATED,
        "{}",
        assignment.body
    );
    let seen = node
        .call(
            Method::GET,
            &format!("/api/v1/rule-sets/{attached}"),
            Some(&member.cookie),
            None,
        )
        .await;
    assert_eq!(seen.status, StatusCode::OK, "{}", seen.body);
    assert_eq!(seen.body["can_update"], false);
    let refused = node
        .call(
            Method::PATCH,
            &format!("/api/v1/rule-sets/{attached}"),
            Some(&member.cookie),
            Some(json!({ "title": "No" })),
        )
        .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);

    // Secrets are write-only (AUT-054): a PUT seals, a GET answers only that one is set.
    let secret = node
        .call(
            Method::PUT,
            &format!("/api/v1/rule-sets/{attached}/settings"),
            Some(&dana.cookie),
            Some(json!({ "values": [
                { "key": "webhook.url", "value": "https://example.com/hook" },
                { "key": "webhook.secret", "secret": "s3cret" }
            ]})),
        )
        .await;
    assert_eq!(secret.status, StatusCode::OK, "{}", secret.body);
    let values = secret.body["values"].as_array().unwrap().clone();
    let url = values.iter().find(|v| v["key"] == "webhook.url").unwrap();
    assert_eq!(url["value"], "https://example.com/hook");
    let secret_value = values
        .iter()
        .find(|v| v["key"] == "webhook.secret")
        .unwrap();
    assert_eq!(secret_value["secret_set"], true);
    assert_eq!(
        secret_value["value"],
        Value::Null,
        "a secret never comes back"
    );
    let stored: (i64,) = sqlx::query_as(
        "select count(*) from rule_settings
         where rule_set_id = $1 and key = 'webhook.secret' and secret_text is not null",
    )
    .bind(attached)
    .fetch_one(&node.state.db)
    .await
    .unwrap();
    assert_eq!(stored.0, 1, "the secret is stored sealed");
}
