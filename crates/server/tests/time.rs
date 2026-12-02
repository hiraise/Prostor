//! The global lists a time entry may carry over HTTP (step 2.4 §7.2): create, change, order,
//! archive, offer to projects, the impact of a deletion and its start — and the side of one
//! project (§7.3): its tracking settings, their impact, and the lists it offers. The purge and
//! the conversion run on a runner, which this node does not start: `crates/service/tests/time.rs`
//! runs them.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use axum::http::{Method, StatusCode};
use prostor_server::throttle::Throttle;
use serde_json::{Value, json};

mod common;

use common::*;

#[tokio::test(flavor = "multi_thread")]
async fn time_019_time_020_time_021_time_025_the_lists_over_http() {
    let node = Node::start(Throttle::default()).await;
    let admin = node.set_up().await;
    let call = |method: Method, path: String, body: Option<Value>| {
        let node = &node;
        let admin = admin.clone();
        async move { node.call(method, &path, Some(&admin), body).await }
    };
    let names = |answer: &Answer| -> Vec<String> {
        answer.body["values"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value["name"].as_str().unwrap().to_owned())
            .collect()
    };

    // The type of work is there from the setup, with its three values.
    let list = call(Method::GET, "/api/v1/time-attributes".into(), None).await;
    assert_eq!(list.status, StatusCode::OK, "{}", list.body);
    assert_eq!(list.body["items"].as_array().unwrap().len(), 1);
    let work = &list.body["items"][0];
    assert_eq!(work["name"], "Work type");
    assert_eq!(work["builtin"], "work_type");
    assert_eq!(work["archived"], false);
    assert_eq!(
        (
            work["values"].as_i64(),
            work["projects"].as_i64(),
            work["version"].as_i64()
        ),
        (Some(3), Some(0), Some(1))
    );
    assert_eq!(list.body["next_cursor"], Value::Null);
    let work_id = work["id"].as_i64().unwrap();
    let one = call(
        Method::GET,
        format!("/api/v1/time-attributes/{work_id}"),
        None,
    )
    .await;
    assert_eq!(names(&one), ["Development", "Documentation", "Testing"]);
    assert_eq!(one.body["projects"], json!([]));

    // Create, with values; the list comes back in its full shape.
    let created = call(
        Method::POST,
        "/api/v1/time-attributes".into(),
        Some(json!({
            "name": "Billable",
            "values": [{ "name": "No", "color": 0 }, { "name": "Yes", "color": 11 }]
        })),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    assert_eq!(created.body["name"], "Billable");
    assert_eq!(created.body["builtin"], Value::Null);
    assert_eq!(created.body["archived"], false);
    assert_eq!(created.body["version"], 1);
    assert_eq!(created.body["values"][0]["name"], "No");
    assert_eq!(created.body["values"][0]["color"], 0);
    assert_eq!(created.body["values"][1]["name"], "Yes");
    assert_eq!(created.body["projects"], json!([]));
    let id = created.body["id"].as_i64().unwrap();
    let (no, yes) = (
        created.body["values"][0]["id"].as_i64().unwrap(),
        created.body["values"][1]["id"].as_i64().unwrap(),
    );
    // The list of all has it now, by name.
    let list = call(Method::GET, "/api/v1/time-attributes".into(), None).await;
    let listed: Vec<&str> = list.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["name"].as_str().unwrap())
        .collect();
    assert_eq!(listed, ["Billable", "Work type"]);

    // Rules: the name's characters, a taken name, a color out of the palette.
    for (body, path, code) in [
        (json!({ "name": "R&D/QA", "values": [] }), "name", "invalid"),
        (json!({ "name": "billable", "values": [] }), "name", "taken"),
        (
            json!({ "name": "Risk", "values": [{ "name": "High", "color": 12 }] }),
            "values.0.color",
            "out_of_range",
        ),
    ] {
        let refused = call(
            Method::POST,
            "/api/v1/time-attributes".into(),
            Some(body.clone()),
        )
        .await;
        assert_eq!(
            refused.status,
            StatusCode::BAD_REQUEST,
            "{body}: {}",
            refused.body
        );
        assert_eq!(refused.body["code"], "invalid_request", "{body}");
        assert_eq!(refused.body["fields"][0]["path"], path, "{body}");
        assert_eq!(refused.body["fields"][0]["code"], code, "{body}");
    }

    // A value goes right after another one.
    let added = call(
        Method::POST,
        format!("/api/v1/time-attributes/{id}/values"),
        Some(json!({ "name": "Perhaps", "color": 2, "after": no })),
    )
    .await;
    assert_eq!(added.status, StatusCode::OK, "{}", added.body);
    assert_eq!(names(&added), ["No", "Perhaps", "Yes"]);
    let perhaps = added.body["values"][1]["id"].as_i64().unwrap();
    let version = added.body["version"].as_i64().unwrap();
    // After a value of another list: not found.
    let foreign = call(
        Method::POST,
        format!("/api/v1/time-attributes/{id}/values"),
        Some(json!({ "name": "Later", "color": 3, "after": one.body["values"][0]["id"] })),
    )
    .await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND, "{}", foreign.body);

    // Change a value on the list's version; a stale one conflicts.
    let changed = call(
        Method::PATCH,
        format!("/api/v1/time-attributes/{id}/values/{yes}"),
        Some(json!({ "name": "Sure", "color": 5, "version": version })),
    )
    .await;
    assert_eq!(changed.status, StatusCode::OK, "{}", changed.body);
    assert_eq!(changed.body["values"][2]["name"], "Sure");
    assert_eq!(changed.body["values"][2]["color"], 5);
    assert!(changed.body["version"].as_i64().unwrap() > version);
    let stale = call(
        Method::PATCH,
        format!("/api/v1/time-attributes/{id}/values/{yes}"),
        Some(json!({ "name": "Maybe", "version": version })),
    )
    .await;
    assert_eq!(stale.status, StatusCode::CONFLICT, "{}", stale.body);

    // Rename the list on its version; move a value first.
    let renamed = call(
        Method::PATCH,
        format!("/api/v1/time-attributes/{id}"),
        Some(json!({ "name": "Invoiced", "version": changed.body["version"] })),
    )
    .await;
    assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.body);
    assert_eq!(renamed.body["name"], "Invoiced");
    let moved = call(
        Method::POST,
        format!("/api/v1/time-attributes/{id}/values/order"),
        Some(json!({ "value_id": perhaps, "after": Value::Null })),
    )
    .await;
    assert_eq!(moved.status, StatusCode::OK, "{}", moved.body);
    assert_eq!(names(&moved), ["Perhaps", "No", "Sure"]);
    let itself = call(
        Method::POST,
        format!("/api/v1/time-attributes/{id}/values/order"),
        Some(json!({ "value_id": perhaps, "after": perhaps })),
    )
    .await;
    assert_eq!(itself.status, StatusCode::BAD_REQUEST, "{}", itself.body);

    // Archive a value, and bring it back; the list too.
    let archived = call(
        Method::POST,
        format!("/api/v1/time-attributes/{id}/values/{perhaps}/archive"),
        None,
    )
    .await;
    assert_eq!(
        archived.body["values"][0]["archived"], true,
        "{}",
        archived.body
    );
    let restored = call(
        Method::POST,
        format!("/api/v1/time-attributes/{id}/values/{perhaps}/restore"),
        None,
    )
    .await;
    assert_eq!(restored.body["values"][0]["archived"], false);
    let archived = call(
        Method::POST,
        format!("/api/v1/time-attributes/{id}/archive"),
        None,
    )
    .await;
    assert_eq!(archived.status, StatusCode::OK, "{}", archived.body);
    assert_eq!(archived.body["archived"], true);
    let restored = call(
        Method::POST,
        format!("/api/v1/time-attributes/{id}/restore"),
        None,
    )
    .await;
    assert_eq!(restored.body["archived"], false);

    // The type of work is never archived or deleted.
    for (method, path) in [
        (
            Method::POST,
            format!("/api/v1/time-attributes/{work_id}/archive"),
        ),
        (Method::DELETE, format!("/api/v1/time-attributes/{work_id}")),
    ] {
        let refused = call(method, path.clone(), None).await;
        assert_eq!(refused.status, StatusCode::CONFLICT, "{path}");
    }

    // Projects: offer the list to one, read them back; a project that is gone is refused.
    let web = call(
        Method::POST,
        "/api/v1/projects".into(),
        Some(json!({ "template": "blank", "name": "Web", "key": "WEB" })),
    )
    .await;
    let web_id = web.body["id"].as_i64().unwrap();
    let offered = call(
        Method::PUT,
        format!("/api/v1/time-attributes/{id}/projects"),
        Some(json!({ "ids": [web_id] })),
    )
    .await;
    assert_eq!(offered.status, StatusCode::OK, "{}", offered.body);
    assert_eq!(offered.body["projects"].as_array().unwrap().len(), 1);
    assert_eq!(offered.body["projects"][0]["id"], web_id);
    assert_eq!(offered.body["projects"][0]["key"], "WEB");
    let projects = call(
        Method::GET,
        format!("/api/v1/time-attributes/{id}/projects"),
        None,
    )
    .await;
    assert_eq!(projects.status, StatusCode::OK, "{}", projects.body);
    assert_eq!(projects.body["hidden"], 0);
    assert_eq!(projects.body["items"][0]["id"], web_id);
    let refused = call(
        Method::PUT,
        format!("/api/v1/time-attributes/{id}/projects"),
        Some(json!({ "ids": [web_id, 999_999] })),
    )
    .await;
    assert_eq!(refused.status, StatusCode::NOT_FOUND, "{}", refused.body);
    // The list of all counts the project.
    let list = call(Method::GET, "/api/v1/time-attributes".into(), None).await;
    let mine = list.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .unwrap();
    assert_eq!(
        (mine["projects"].as_i64(), mine["values"].as_i64()),
        (Some(1), Some(3))
    );

    // The impact of a deletion: entries and their projects.
    for path in [
        format!("/api/v1/time-attributes/{id}/impact"),
        format!("/api/v1/time-attributes/{id}/values/{perhaps}/impact"),
    ] {
        let impact = call(Method::GET, path.clone(), None).await;
        assert_eq!(impact.status, StatusCode::OK, "{path}: {}", impact.body);
        assert_eq!(impact.body, json!({ "entries": 0, "projects": 0 }));
    }

    // Delete a value, then the list: each starts the purge, once.
    let deleted = call(
        Method::DELETE,
        format!("/api/v1/time-attributes/{id}/values/{perhaps}"),
        None,
    )
    .await;
    assert_eq!(deleted.status, StatusCode::ACCEPTED, "{}", deleted.body);
    let again = call(
        Method::DELETE,
        format!("/api/v1/time-attributes/{id}/values/{perhaps}"),
        None,
    )
    .await;
    assert_eq!(again.status, StatusCode::ACCEPTED, "{}", again.body);
    let deleted = call(
        Method::DELETE,
        format!("/api/v1/time-attributes/{id}"),
        None,
    )
    .await;
    assert_eq!(deleted.status, StatusCode::ACCEPTED, "{}", deleted.body);
    // Two purges are queued, one for the value and one for the list.
    let jobs = call(Method::GET, "/api/v1/admin/jobs".into(), None).await;
    assert_eq!(jobs.status, StatusCode::OK, "{}", jobs.body);
    let queued = jobs.body.to_string().matches("\"time.purge\"").count();
    assert_eq!(queued, 2, "{}", jobs.body);
    // A list that is not there.
    let missing = call(Method::GET, "/api/v1/time-attributes/999999".into(), None).await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND, "{}", missing.body);

    // Without a session nothing is read.
    let anonymous = node
        .call(Method::GET, "/api/v1/time-attributes", None, None)
        .await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
}

/// The tracking settings of a project over HTTP (TIME-009…TIME-013): the view, the change with
/// the rules of its fields, the version and the conversion it queues, and the impact.
#[tokio::test(flavor = "multi_thread")]
async fn time_009_time_010_time_011_time_012_time_013_the_settings_over_http() {
    let node = Node::start(Throttle::default()).await;
    let admin = node.set_up().await;
    let call = |method: Method, path: String, body: Option<Value>| {
        let node = &node;
        let admin = admin.clone();
        async move { node.call(method, &path, Some(&admin), body).await }
    };
    let tracking = "/api/v1/projects/424242/time-tracking".to_owned();
    assert_eq!(
        call(Method::GET, tracking, None).await.status,
        StatusCode::NOT_FOUND
    );

    let created = call(
        Method::POST,
        "/api/v1/projects".into(),
        Some(json!({ "template": "blank", "name": "Web", "key": "WEB" })),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let web = created.body["id"].as_i64().unwrap();
    let path = format!("/api/v1/projects/{web}/time-tracking");

    // Nothing set: off, both slots empty, the work type among those to add.
    let view = call(Method::GET, path.clone(), None).await;
    assert_eq!(view.status, StatusCode::OK, "{}", view.body);
    assert_eq!(view.body["version"], 1);
    assert_eq!(view.body["setup_job"], Value::Null);
    assert_eq!(
        (
            view.body["tracking"]["enabled"].clone(),
            view.body["tracking"]["estimation_field_id"].clone(),
            view.body["tracking"]["spent_field_id"].clone()
        ),
        (json!(false), Value::Null, Value::Null)
    );
    assert_eq!(view.body["attributes"], json!([]));
    assert_eq!(view.body["available"][0]["name"], "Work type");
    assert_eq!(view.body["available"][0]["builtin"], "work_type");
    assert_eq!(view.body["available"][0].as_object().unwrap().len(), 3);
    assert_eq!(view.body["can"]["log"], true);
    assert_eq!(view.body["can"]["edit_any"], true);

    // The project's built-in duration fields.
    let fields = call(Method::GET, format!("/api/v1/projects/{web}/fields"), None).await;
    assert_eq!(fields.status, StatusCode::OK, "{}", fields.body);
    let rows: Vec<&Value> = match fields.body.as_array() {
        Some(rows) => rows.iter().collect(),
        None => fields.body["items"].as_array().unwrap().iter().collect(),
    };
    let id_of = |key: &str| {
        rows.iter()
            .find(|row| row["field"]["builtin"] == json!(key))
            .map(|row| row["field"]["id"].as_i64().unwrap())
            .unwrap()
    };
    let (estimation, spent) = (id_of("estimation"), id_of("spent_time"));

    // The rules: a field the project does not have, and the switch without a spent field.
    for (body, field, problem) in [
        (
            json!({ "estimation_field_id": 424242, "version": 1 }),
            "estimation_field_id",
            "invalid",
        ),
        (
            json!({ "enabled": true, "version": 1 }),
            "spent_field_id",
            "required",
        ),
    ] {
        let refused = call(Method::PUT, path.clone(), Some(body.clone())).await;
        assert_eq!(
            refused.status,
            StatusCode::BAD_REQUEST,
            "{body}: {}",
            refused.body
        );
        assert_eq!(refused.body["fields"][0]["path"], field, "{body}");
        assert_eq!(refused.body["fields"][0]["code"], problem, "{body}");
    }

    // On with the built-in fields: the work type comes, a conversion is queued, the version moves.
    let view = call(
        Method::PUT,
        path.clone(),
        Some(json!({
            "enabled": true,
            "estimation_field_id": estimation,
            "spent_field_id": spent,
            "version": 1
        })),
    )
    .await;
    assert_eq!(view.status, StatusCode::OK, "{}", view.body);
    assert_eq!(view.body["version"], 2);
    assert_eq!(view.body["tracking"]["enabled"], true);
    assert_eq!(view.body["tracking"]["estimation_field_id"], estimation);
    assert_eq!(view.body["tracking"]["spent_field_id"], spent);
    assert_eq!(view.body["available"], json!([]));
    let work = &view.body["attributes"][0];
    assert_eq!(work["attribute"]["builtin"], "work_type");
    let names: Vec<&str> = work["values"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Development", "Documentation", "Testing"]);
    assert_eq!(view.body["setup_job"]["state"], "queued");
    assert_eq!(
        view.body["setup_job"]["progress"],
        json!({ "done": 0, "total": null })
    );
    assert_eq!(view.body["setup_job"]["cancel_requested"], false);

    // A stale version.
    let refused = call(
        Method::PUT,
        path.clone(),
        Some(json!({ "enabled": false, "version": 1 })),
    )
    .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);

    // An absent field stays; `null` clears.
    let view = call(
        Method::PUT,
        path.clone(),
        Some(json!({ "estimation_field_id": null, "version": 2 })),
    )
    .await;
    assert_eq!(view.status, StatusCode::OK, "{}", view.body);
    assert_eq!(view.body["version"], 3);
    assert_eq!(view.body["tracking"]["enabled"], true);
    assert_eq!(view.body["tracking"]["estimation_field_id"], Value::Null);
    assert_eq!(view.body["tracking"]["spent_field_id"], spent);

    // What a spent field holds; a field that is none of the project's is refused.
    let impact = call(
        Method::GET,
        format!("{path}/impact?spent_field={spent}"),
        None,
    )
    .await;
    assert_eq!(impact.status, StatusCode::OK, "{}", impact.body);
    assert_eq!(impact.body, json!({ "issues": 0, "minutes": 0 }));
    let refused = call(
        Method::GET,
        format!("{path}/impact?spent_field=424242"),
        None,
    )
    .await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{}", refused.body);
}

/// The lists a project offers over HTTP (TIME-017, TIME-018, TIME-022…TIME-025): add, create
/// from the project, switch a value, a value of its own with its change, impact and deletion,
/// and the work type that stays while tracking is on.
#[tokio::test(flavor = "multi_thread")]
async fn time_018_time_022_time_023_time_024_time_025_the_lists_over_http() {
    let node = Node::start(Throttle::default()).await;
    let admin = node.set_up().await;
    let call = |method: Method, path: String, body: Option<Value>| {
        let node = &node;
        let admin = admin.clone();
        async move { node.call(method, &path, Some(&admin), body).await }
    };
    let names = |answer: &Answer, name: &str| -> Vec<String> {
        answer.body["attributes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|list| list["attribute"]["name"] == json!(name))
            .unwrap()["values"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value["name"].as_str().unwrap().to_owned())
            .collect()
    };
    let lists = |answer: &Answer| -> Vec<String> {
        answer.body["attributes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|list| list["attribute"]["name"].as_str().unwrap().to_owned())
            .collect()
    };
    let web = call(
        Method::POST,
        "/api/v1/projects".into(),
        Some(json!({ "template": "blank", "name": "Web", "key": "WEB" })),
    )
    .await
    .body["id"]
        .as_i64()
        .unwrap();
    let lists_path = format!("/api/v1/projects/{web}/time-attributes");
    let fields = call(Method::GET, format!("/api/v1/projects/{web}/fields"), None).await;
    let rows: Vec<&Value> = match fields.body.as_array() {
        Some(rows) => rows.iter().collect(),
        None => fields.body["items"].as_array().unwrap().iter().collect(),
    };
    let spent = rows
        .iter()
        .find(|row| row["field"]["builtin"] == json!("spent_time"))
        .map(|row| row["field"]["id"].as_i64().unwrap())
        .unwrap();
    let all = call(Method::GET, "/api/v1/time-attributes".into(), None).await;
    let work = all.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|list| list["builtin"] == json!("work_type"))
        .unwrap()["id"]
        .as_i64()
        .unwrap();

    // A global list the project adds, and one created from the project (TIME-023, TIME-022).
    let billable = call(
        Method::POST,
        "/api/v1/time-attributes".into(),
        Some(json!({ "name": "Billable", "values": [{ "name": "No", "color": 0 }, { "name": "Yes", "color": 11 }] })),
    )
    .await;
    assert_eq!(billable.status, StatusCode::CREATED, "{}", billable.body);
    let (billable, no) = (
        billable.body["id"].as_i64().unwrap(),
        billable.body["values"][0]["id"].as_i64().unwrap(),
    );
    let view = call(
        Method::PUT,
        lists_path.clone(),
        Some(json!({ "add": [billable] })),
    )
    .await;
    assert_eq!(view.status, StatusCode::OK, "{}", view.body);
    assert_eq!(lists(&view), ["Billable"]);
    assert_eq!(names(&view, "Billable"), ["No", "Yes"]);
    assert_eq!(view.body["available"][0]["name"], "Work type");

    let created = call(
        Method::POST,
        lists_path.clone(),
        Some(json!({ "name": "Risk", "values": [{ "name": "High", "color": 1 }] })),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let risk = created.body["attributes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|list| list["attribute"]["name"] == json!("Risk"))
        .unwrap()["attribute"]["id"]
        .as_i64()
        .unwrap();
    assert_eq!(names(&created, "Risk"), ["High"]);
    // Global from birth, offered to the project alone.
    let one = call(Method::GET, format!("/api/v1/time-attributes/{risk}"), None).await;
    assert_eq!(one.body["projects"].as_array().unwrap().len(), 1);
    assert_eq!(one.body["projects"][0]["id"], web);
    let refused = call(
        Method::POST,
        lists_path.clone(),
        Some(json!({ "name": "risk", "values": [] })),
    )
    .await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{}", refused.body);
    assert_eq!(refused.body["fields"][0]["path"], "name");
    assert_eq!(refused.body["fields"][0]["code"], "taken");

    // A global value the project switches off; a value of its own (TIME-018).
    let values = format!("{lists_path}/{billable}/values");
    let view = call(Method::PUT, values.clone(), Some(json!({ "off": [no] }))).await;
    assert_eq!(view.status, StatusCode::OK, "{}", view.body);
    assert_eq!(names(&view, "Billable"), ["Yes"]);
    let view = call(
        Method::POST,
        values.clone(),
        Some(json!({ "name": "Maybe", "color": 3 })),
    )
    .await;
    assert_eq!(view.status, StatusCode::CREATED, "{}", view.body);
    assert_eq!(names(&view, "Billable"), ["Yes", "Maybe"]);
    let maybe = view.body["attributes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|list| list["attribute"]["id"] == billable)
        .unwrap()["values"][1]["id"]
        .as_i64()
        .unwrap();
    let refused = call(
        Method::POST,
        values.clone(),
        Some(json!({ "name": "maybe", "color": 4 })),
    )
    .await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{}", refused.body);
    assert_eq!(refused.body["fields"][0]["code"], "taken");
    let refused = call(Method::PUT, values.clone(), Some(json!({ "on": [maybe] }))).await;
    assert_eq!(refused.status, StatusCode::NOT_FOUND, "{}", refused.body);

    // The project's own value changes; a global one is not theirs to change.
    let own = format!("/api/v1/projects/{web}/time-values/{maybe}");
    let view = call(
        Method::PATCH,
        own.clone(),
        Some(json!({ "name": "Perhaps" })),
    )
    .await;
    assert_eq!(view.status, StatusCode::OK, "{}", view.body);
    assert_eq!(names(&view, "Billable"), ["Yes", "Perhaps"]);
    let refused = call(
        Method::PATCH,
        format!("/api/v1/projects/{web}/time-values/{no}"),
        Some(json!({ "name": "Nope" })),
    )
    .await;
    assert_eq!(refused.status, StatusCode::NOT_FOUND, "{}", refused.body);

    // The impact of a deletion and its start (TIME-025).
    let impact = call(Method::GET, format!("{own}/impact"), None).await;
    assert_eq!(impact.status, StatusCode::OK, "{}", impact.body);
    assert_eq!(impact.body, json!({ "entries": 0, "projects": 0 }));
    let deleted = call(Method::DELETE, own, None).await;
    assert_eq!(deleted.status, StatusCode::ACCEPTED, "{}", deleted.body);

    // The work type leaves a project without tracking, and stays in one with it (TIME-017,
    // TIME-024).
    let view = call(
        Method::PUT,
        lists_path.clone(),
        Some(json!({ "add": [work] })),
    )
    .await;
    assert_eq!(view.status, StatusCode::OK, "{}", view.body);
    let view = call(
        Method::PUT,
        lists_path.clone(),
        Some(json!({ "remove": [work] })),
    )
    .await;
    assert_eq!(view.status, StatusCode::OK, "{}", view.body);
    assert_eq!(lists(&view), ["Billable", "Risk"]);
    let view = call(
        Method::PUT,
        format!("/api/v1/projects/{web}/time-tracking"),
        Some(json!({ "enabled": true, "spent_field_id": spent, "version": view.body["version"].as_i64().unwrap() })),
    )
    .await;
    assert_eq!(view.status, StatusCode::OK, "{}", view.body);
    let listed: Vec<&str> = view.body["attributes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|list| list["attribute"]["name"].as_str().unwrap())
        .collect();
    assert!(listed.contains(&"Work type"), "{listed:?}");
    let refused = call(Method::PUT, lists_path, Some(json!({ "remove": [work] }))).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
}

/// The entries of an issue and the drafts of the log-time form over HTTP: a page, several
/// records in one request or none, the shape of an entry, editing, the placeholder and its
/// restore, the sum in the spent field, the caller's draft, and tracking off.
#[tokio::test(flavor = "multi_thread")]
async fn time_027_time_029_time_030_time_033_time_035_the_entries_over_http() {
    let node = Node::start(Throttle::default()).await;
    let admin = node.set_up().await;
    let call = |method: Method, path: String, body: Option<Value>| {
        let node = &node;
        let admin = admin.clone();
        async move { node.call(method, &path, Some(&admin), body).await }
    };
    let minutes_of = |entry: &Value| entry["minutes"].as_i64().unwrap();

    // A project tracking time over its built-in fields.
    let created = call(
        Method::POST,
        "/api/v1/projects".into(),
        Some(json!({ "template": "blank", "name": "Timed", "key": "TIM" })),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let project = created.body["id"].as_i64().unwrap();
    let settings = format!("/api/v1/projects/{project}/time-tracking");
    let fields = call(
        Method::GET,
        format!("/api/v1/projects/{project}/fields"),
        None,
    )
    .await;
    let rows: Vec<&Value> = match fields.body.as_array() {
        Some(rows) => rows.iter().collect(),
        None => fields.body["items"].as_array().unwrap().iter().collect(),
    };
    let id_of = |key: &str| {
        rows.iter()
            .find(|row| row["field"]["builtin"] == json!(key))
            .map(|row| row["field"]["id"].as_i64().unwrap())
            .unwrap()
    };
    let (estimation, spent) = (id_of("estimation"), id_of("spent_time"));
    let on = call(
        Method::PUT,
        settings.clone(),
        Some(json!({
            "enabled": true,
            "estimation_field_id": estimation,
            "spent_field_id": spent,
            "version": 1
        })),
    )
    .await;
    assert_eq!(on.status, StatusCode::OK, "{}", on.body);
    let created = call(
        Method::POST,
        "/api/v1/issues".into(),
        Some(json!({ "project": project, "summary": "Timed" })),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let issue = created.body["issue"]["id"].as_i64().unwrap();
    let readable_id = created.body["issue"]["readable_id"].clone();
    let entries = format!("/api/v1/issues/{issue}/time-entries");
    let entry_path =
        |entry: &Value| format!("/api/v1/time-entries/{}", entry["id"].as_i64().unwrap());
    // What the spent field holds on the issue, in minutes. One issue in full is the body
    // itself; a change's answer carries it under `issue`.
    let mirror = |body: &Value| {
        body["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|held| held["field"]["id"] == spent)
            .unwrap_or_else(|| panic!("no spent field {spent}: {}", body["fields"]))["minutes"]
            .as_i64()
    };

    // Nothing yet: an empty page, an empty field, the time of the issue.
    let page = call(Method::GET, entries.clone(), None).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    assert_eq!(
        (
            page.body["items"].as_array().unwrap().len(),
            page.body["next_cursor"].clone()
        ),
        (0, Value::Null)
    );
    let view = call(Method::GET, format!("/api/v1/issues/{issue}"), None).await;
    assert_eq!(view.status, StatusCode::OK, "{}", view.body);
    assert_eq!(mirror(&view.body), None);
    let time = &view.body["time"];
    assert_eq!(
        time["tracking"],
        json!({
            "enabled": true,
            "estimation_field_id": estimation,
            "spent_field_id": spent
        })
    );
    assert_eq!(
        time["can"],
        json!({
            "log": true,
            "log_for_others": true,
            "read": true,
            "edit_own": true,
            "edit_any": true
        })
    );
    assert_eq!(
        (time["has_entries"].clone(), time["subtasks"].clone()),
        (json!(false), Value::Null)
    );
    // An issue that is not there.
    assert_eq!(
        call(
            Method::GET,
            "/api/v1/issues/424242/time-entries".into(),
            None
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );

    // A bad record is named at its path; with a good one beside it nothing is written.
    for (records, field) in [
        (json!([]), "records"),
        (
            json!([{ "date": "2026-11-03", "minutes": 0 }]),
            "records.0.minutes",
        ),
        (
            json!([
                { "date": "2026-11-03", "minutes": 30 },
                { "date": "2026-11-03", "minutes": 30, "type_id": 424242 }
            ]),
            "records.1.type_id",
        ),
    ] {
        let refused = call(
            Method::POST,
            entries.clone(),
            Some(json!({ "records": records })),
        )
        .await;
        assert_eq!(
            refused.status,
            StatusCode::BAD_REQUEST,
            "{field}: {}",
            refused.body
        );
        assert_eq!(refused.body["fields"][0]["path"], field, "{}", refused.body);
    }
    assert_eq!(
        call(Method::GET, entries.clone(), None).await.body["items"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    // Several records are one request, answered in their order.
    let logged = call(
        Method::POST,
        entries.clone(),
        Some(json!({ "records": [
            { "date": "2026-11-03", "minutes": 30, "description": "**First**" },
            { "date": "2026-11-04", "minutes": 45 }
        ] })),
    )
    .await;
    assert_eq!(logged.status, StatusCode::CREATED, "{}", logged.body);
    let made = logged.body.as_array().unwrap();
    assert_eq!(made.iter().map(minutes_of).collect::<Vec<_>>(), [30, 45]);
    let (first, second) = (made[0].clone(), made[1].clone());
    assert_eq!(
        (
            first["issue"]["id"].clone(),
            first["issue"]["readable_id"].clone(),
            first["issue"]["summary"].clone(),
            first["issue"]["project"]["id"].clone(),
            first["issue"]["project"]["key"].clone()
        ),
        (
            json!(issue),
            readable_id,
            json!("Timed"),
            json!(project),
            json!("TIM")
        )
    );
    assert_eq!(first["author"], first["creator"]);
    assert_eq!(
        (
            first["date"].clone(),
            first["kind"].clone(),
            first["type"].clone(),
            first["attributes"].clone(),
            first["description"].clone(),
            first["origin"].clone(),
            first["updated_at"].clone(),
            first["deleted"].clone(),
            first["version"].clone()
        ),
        (
            json!("2026-11-03"),
            json!("work"),
            Value::Null,
            json!([]),
            json!("**First**"),
            json!("web"),
            Value::Null,
            Value::Null,
            json!(1)
        )
    );
    assert!(
        first["html"].as_str().unwrap().contains("<strong>"),
        "{}",
        first["html"]
    );
    assert!(first["created_at"].is_string());

    // The field holds the sum; the page is newest first, by pages.
    let view = call(Method::GET, format!("/api/v1/issues/{issue}"), None).await;
    assert_eq!(mirror(&view.body), Some(75));
    assert_eq!(view.body["time"]["has_entries"], true);
    let page = call(Method::GET, entries.clone(), None).await;
    assert_eq!(
        page.body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(minutes_of)
            .collect::<Vec<_>>(),
        [45, 30]
    );
    let head = call(Method::GET, format!("{entries}?limit=1"), None).await;
    assert_eq!(head.body["items"].as_array().unwrap().len(), 1);
    assert_eq!(minutes_of(&head.body["items"][0]), 45);
    let cursor = head.body["next_cursor"].as_str().unwrap().to_owned();
    let tail = call(
        Method::GET,
        format!("{entries}?limit=1&cursor={cursor}"),
        None,
    )
    .await;
    assert_eq!(tail.status, StatusCode::OK, "{}", tail.body);
    assert_eq!(minutes_of(&tail.body["items"][0]), 30);
    assert_eq!(tail.body["next_cursor"], Value::Null);

    // One entry; one that is not there.
    let one = call(Method::GET, entry_path(&first), None).await;
    assert_eq!(
        (one.status, one.body.clone()),
        (StatusCode::OK, first.clone())
    );
    assert_eq!(
        call(Method::GET, "/api/v1/time-entries/424242".into(), None)
            .await
            .status,
        StatusCode::NOT_FOUND
    );

    // Edited: the minutes, the description, the version; a stale version conflicts.
    let edited = call(
        Method::PATCH,
        entry_path(&first),
        Some(json!({ "minutes": 60, "description": "**Changed**", "version": 1 })),
    )
    .await;
    assert_eq!(edited.status, StatusCode::OK, "{}", edited.body);
    assert_eq!(
        (
            minutes_of(&edited.body),
            edited.body["description"].clone(),
            edited.body["version"].clone()
        ),
        (60, json!("**Changed**"), json!(2))
    );
    assert!(edited.body["html"].as_str().unwrap().contains("<strong>"));
    assert!(edited.body["updated_at"].is_string());
    let stale = call(
        Method::PATCH,
        entry_path(&first),
        Some(json!({ "minutes": 61, "version": 1 })),
    )
    .await;
    assert_eq!(stale.status, StatusCode::CONFLICT, "{}", stale.body);
    let view = call(Method::GET, format!("/api/v1/issues/{issue}"), None).await;
    assert_eq!(mirror(&view.body), Some(105));

    // Deleted: a placeholder whose minutes left the sum.
    assert_eq!(
        call(Method::DELETE, entry_path(&first), None).await.status,
        StatusCode::NO_CONTENT
    );
    let gone = call(Method::GET, entry_path(&first), None).await;
    assert_eq!(gone.status, StatusCode::OK, "{}", gone.body);
    assert_eq!(
        (
            minutes_of(&gone.body),
            gone.body["description"].clone(),
            gone.body["html"].clone(),
            gone.body["refs"].clone()
        ),
        (60, Value::Null, json!(""), Value::Null)
    );
    assert!(gone.body["deleted"]["at"].is_string());
    assert_eq!(gone.body["deleted"]["by"]["id"], gone.body["author"]["id"]);
    let page = call(Method::GET, entries.clone(), None).await;
    assert_eq!(page.body["items"].as_array().unwrap().len(), 2);
    let view = call(Method::GET, format!("/api/v1/issues/{issue}"), None).await;
    assert_eq!(mirror(&view.body), Some(45));
    // A deleted entry takes no edit.
    let refused = call(
        Method::PATCH,
        entry_path(&first),
        Some(json!({ "minutes": 61, "version": 2 })),
    )
    .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);

    // Restored: its minutes are back.
    let back = call(
        Method::POST,
        format!("{}/restore", entry_path(&first)),
        None,
    )
    .await;
    assert_eq!(back.status, StatusCode::OK, "{}", back.body);
    assert_eq!(
        (
            minutes_of(&back.body),
            back.body["deleted"].clone(),
            back.body["description"].clone()
        ),
        (60, Value::Null, json!("**Changed**"))
    );
    let view = call(Method::GET, format!("/api/v1/issues/{issue}"), None).await;
    assert_eq!(mirror(&view.body), Some(105));

    // Several by id; one that is not there is left out.
    let batch = call(
        Method::POST,
        "/api/v1/time-entries/batch".into(),
        Some(json!({ "ids": [first["id"].clone(), second["id"].clone(), 424242] })),
    )
    .await;
    assert_eq!(batch.status, StatusCode::OK, "{}", batch.body);
    let mut minutes: Vec<i64> = batch.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(minutes_of)
        .collect();
    minutes.sort_unstable();
    assert_eq!(minutes, [45, 60]);

    // The caller's draft of the log-time form: none, saved, read back, replaced, gone.
    let draft = format!("/api/v1/issues/{issue}/time-entry-draft");
    let none = call(Method::GET, draft.clone(), None).await;
    assert_eq!(
        (none.status, none.body.clone()),
        (StatusCode::OK, Value::Null)
    );
    let saved = call(
        Method::POST,
        draft.clone(),
        Some(json!({ "records": [{ "minutes": 15, "description": "Later" }] })),
    )
    .await;
    assert_eq!(saved.status, StatusCode::CREATED, "{}", saved.body);
    assert_eq!(
        (
            saved.body["issue"].clone(),
            saved.body["records"][0]["minutes"].clone(),
            saved.body["records"][0]["description"].clone()
        ),
        (json!(issue), json!(15), json!("Later"))
    );
    assert_eq!(
        call(Method::GET, draft.clone(), None).await.body,
        saved.body
    );
    let drafts = format!(
        "/api/v1/time-entry-drafts/{}",
        saved.body["id"].as_i64().unwrap()
    );
    // A draft takes at most 100 records.
    let many: Vec<Value> = (0..101).map(|_| json!({ "minutes": 1 })).collect();
    let refused = call(
        Method::PUT,
        drafts.clone(),
        Some(json!({ "records": many })),
    )
    .await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{}", refused.body);
    let replaced = call(
        Method::PUT,
        drafts.clone(),
        Some(json!({ "records": [{ "minutes": 20 }] })),
    )
    .await;
    assert_eq!(replaced.status, StatusCode::OK, "{}", replaced.body);
    assert_eq!(
        (
            replaced.body["id"].clone(),
            replaced.body["records"][0]["minutes"].clone(),
            replaced.body["records"][0]["description"].clone()
        ),
        (saved.body["id"].clone(), json!(20), Value::Null)
    );
    assert_eq!(
        call(Method::DELETE, drafts.clone(), None).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        call(Method::GET, draft.clone(), None).await.body,
        Value::Null
    );
    assert_eq!(
        call(Method::DELETE, drafts.clone(), None).await.status,
        StatusCode::NOT_FOUND
    );

    // Tracking off: nobody logs, and the answer says why.
    let off = call(
        Method::PUT,
        settings.clone(),
        Some(json!({ "enabled": false, "version": 2 })),
    )
    .await;
    assert_eq!(off.status, StatusCode::OK, "{}", off.body);
    let refused = call(
        Method::POST,
        entries.clone(),
        Some(json!({ "records": [{ "date": "2026-11-05", "minutes": 30 }] })),
    )
    .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    assert_eq!(refused.code(), "time_tracking_off");
}

/// time_038: the listing across issues over HTTP — by a project, a period and `none` among the
/// types; a page after a page by the day; a parameter that does not read names itself.
#[tokio::test(flavor = "multi_thread")]
async fn time_038_the_listing_across_issues_over_http() {
    let node = Node::start(Throttle::default()).await;
    let admin = node.set_up().await;
    let call = |method: Method, path: String, body: Option<Value>| {
        let node = &node;
        let admin = admin.clone();
        async move { node.call(method, &path, Some(&admin), body).await }
    };

    // A project tracking time over its built-in fields, with two issues and three entries.
    let created = call(
        Method::POST,
        "/api/v1/projects".into(),
        Some(json!({ "template": "blank", "name": "Timed", "key": "TIM" })),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let project = created.body["id"].as_i64().unwrap();
    let fields = call(
        Method::GET,
        format!("/api/v1/projects/{project}/fields"),
        None,
    )
    .await;
    let rows: Vec<&Value> = match fields.body.as_array() {
        Some(rows) => rows.iter().collect(),
        None => fields.body["items"].as_array().unwrap().iter().collect(),
    };
    let id_of = |key: &str| {
        rows.iter()
            .find(|row| row["field"]["builtin"] == json!(key))
            .map(|row| row["field"]["id"].as_i64().unwrap())
            .unwrap()
    };
    let on = call(
        Method::PUT,
        format!("/api/v1/projects/{project}/time-tracking"),
        Some(json!({
            "enabled": true,
            "estimation_field_id": id_of("estimation"),
            "spent_field_id": id_of("spent_time"),
            "version": 1
        })),
    )
    .await;
    assert_eq!(on.status, StatusCode::OK, "{}", on.body);
    let mut issues = Vec::new();
    for summary in ["One", "Two"] {
        let created = call(
            Method::POST,
            "/api/v1/issues".into(),
            Some(json!({ "project": project, "summary": summary })),
        )
        .await;
        assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
        issues.push(created.body["issue"]["id"].as_i64().unwrap());
    }
    let record = |date: &str, minutes: i64| {
        json!({ "records": [{
            "date": date, "minutes": minutes, "type_id": null, "attributes": [],
            "author_id": null, "description": null
        }] })
    };
    for (issue, date, minutes) in [
        (issues[0], "2026-11-03", 60),
        (issues[1], "2026-11-05", 30),
        (issues[0], "2026-11-03", 15),
    ] {
        let logged = call(
            Method::POST,
            format!("/api/v1/issues/{issue}/time-entries"),
            Some(record(date, minutes)),
        )
        .await;
        assert!(logged.status.is_success(), "{}", logged.body);
    }
    let ids = |page: &Value| {
        page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| {
                (
                    entry["date"].as_str().unwrap().to_owned(),
                    entry["minutes"].as_i64().unwrap(),
                )
            })
            .collect::<Vec<_>>()
    };

    // Newest first by the day, the later entry of one day first; each with its issue.
    let listing = format!("/api/v1/time-entries?project={project}");
    let page = call(Method::GET, listing.clone(), None).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    assert_eq!(
        ids(&page.body),
        [
            ("2026-11-05".to_owned(), 30),
            ("2026-11-03".to_owned(), 15),
            ("2026-11-03".to_owned(), 60)
        ]
    );
    assert_eq!(page.body["items"][1]["issue"]["readable_id"], "TIM-1");
    let period = call(
        Method::GET,
        "/api/v1/time-entries?from=2026-11-04&to=2026-11-06".into(),
        None,
    )
    .await;
    assert_eq!(period.status, StatusCode::OK, "{}", period.body);
    assert_eq!(ids(&period.body), [("2026-11-05".to_owned(), 30)]);
    let untyped = call(
        Method::GET,
        format!("{listing}&types=none&authors=1,2"),
        None,
    )
    .await;
    assert_eq!(untyped.status, StatusCode::OK, "{}", untyped.body);
    assert_eq!(ids(&untyped.body).len(), 3);

    // A page of two, then the rest after the day and the id of the last entry.
    let first = call(Method::GET, format!("{listing}&limit=2"), None).await;
    assert_eq!(ids(&first.body).len(), 2);
    let cursor = first.body["next_cursor"].as_str().unwrap();
    let second = call(
        Method::GET,
        format!("{listing}&limit=2&cursor={cursor}"),
        None,
    )
    .await;
    assert_eq!(second.status, StatusCode::OK, "{}", second.body);
    assert_eq!(ids(&second.body), [("2026-11-03".to_owned(), 60)]);
    assert!(second.body["next_cursor"].is_null());

    // A parameter that does not read names itself.
    for (path, field) in [
        ("types=abc", "types"),
        ("attributes=5", "attributes"),
        ("authors=ann", "authors"),
        ("from=2026-11-09&to=2026-11-02", "from"),
    ] {
        let refused = call(Method::GET, format!("/api/v1/time-entries?{path}"), None).await;
        assert_eq!(
            refused.status,
            StatusCode::BAD_REQUEST,
            "{path}: {}",
            refused.body
        );
        assert_eq!(refused.body["fields"][0]["path"], field, "{path}");
    }
}
