//! Video worker against its goldens: every scenario in
//! `video_scenarios.json` has a recorded result
//! (`video_scenarios.golden.json`) and runs through this crate, each on a fresh
//! database under the same clock, with the same canned platform answers;
//! every step's result, every request and every table must come out identical.

mod support;

use delivery::video_retention::{post_draft_references_asset, prune_expired_videos};
use delivery::video_worker::{recover_video_locks, run_video_cycle};
use futures_util::FutureExt as _;
use futures_util::future::LocalBoxFuture;
use serde_json::{Value, json};
use support::Scenario;

fn call<'a>(scenario: &'a Scenario, name: &'a str, args: Vec<Value>) -> LocalBoxFuture<'a, Result<Value, String>> {
    async move {
        let delivery = scenario.delivery();
        let failed = |error: delivery::Error| error.to_string();
        Ok(match name {
            "cycle" => json!(run_video_cycle(&delivery).await.map_err(failed)?),
            "recover" => json!(recover_video_locks(&delivery).map_err(failed)?),
            "prune" => {
                prune_expired_videos(&delivery).map_err(failed)?;
                Value::Null
            }
            "references" => {
                json!(post_draft_references_asset(scenario.sqlite(), args[0].as_i64().unwrap()).map_err(failed)?)
            }
            "authFailure" => {
                let target = args[0].as_str().unwrap();
                delivery
                    .boundaries
                    .auth_circuit
                    .record_failure(scenario.sqlite(), target)
                    .map_err(failed)?;
                Value::Null
            }
            "asset" => {
                // The asset row names its file by absolute path, which only the run knows.
                let (id, file, kind, sha256) = (
                    args[0].as_i64().unwrap(),
                    args[1].as_str().unwrap(),
                    args[2].as_str().unwrap(),
                    args[3].as_str().unwrap(),
                );
                let local_path = scenario.data.join(file);
                scenario
                    .sqlite()
                    .execute(
                        "INSERT INTO studio_media_assets (id, actor_id, kind, mime_type, filename, local_path, byte_size, sha256, source, created_at) VALUES (?, 42, ?, ?, ?, ?, 32, ?, 'upload', '2026-03-01T09:00:00.000Z')",
                        db::rusqlite::params![
                            id,
                            kind,
                            if kind == "video" { "video/mp4" } else { "image/jpeg" },
                            file.rsplit('/').next().unwrap(),
                            local_path.to_string_lossy(),
                            sha256
                        ],
                    )
                    .map_err(|error| error.to_string())?;
                Value::Null
            }
            "exists" => Value::Array(
                args.iter()
                    .map(|file| scenario.data.join(file.as_str().unwrap()).exists().into())
                    .collect(),
            ),
            other => panic!("unknown call {other}"),
        })
    }
    .boxed_local()
}

#[test]
fn video_worker_matches_typescript() {
    support::compare("video_scenarios.json", call, "video");
}

/// The shared spec with these scenarios instead of its own: Rust-only cases
/// for what the goldens do differently on purpose.
/// `Null` keeps the spec's own scenarios.
fn rust_only(scenarios: Value) -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/video_scenarios.json");
    let mut spec: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    if !scenarios.is_null() {
        spec["scenarios"] = scenarios;
    }
    spec
}

fn rows<'a>(outcome: &'a Value, table: &str) -> Vec<&'a str> {
    outcome["tables"][table]
        .as_array()
        .map(|rows| rows.iter().map(|row| row.as_str().unwrap()).collect())
        .unwrap_or_default()
}

#[test]
fn zernio_sends_trial_params_only_for_an_explicit_trial() {
    let base = rust_only(Value::Null);
    let scenario = base["scenarios"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "zernio prepare is a checkpoint and the linked publication is published")
        .unwrap();
    for (index, choice) in [None, Some("false"), Some("true"), Some("\"true\"")]
        .into_iter()
        .enumerate()
    {
        let trial = choice == Some("true");
        let mut spec = rust_only(json!([scenario]));
        if let Some(choice) = choice {
            let steps = spec["scenarios"][0]["steps"].as_array_mut().unwrap();
            steps.insert(steps.len() - 1, json!({"sql":format!(
                "UPDATE video_targets SET metadata_json = json_set(metadata_json, '$.instagramTrial', json('{choice}')) WHERE id = 1"
            )}));
        }
        let outcome = &support::rust_side(&spec, call, &format!("trial-mode-{}-{index}", std::process::id()))[0];
        let requests = outcome["requests"].as_array().unwrap();
        assert_eq!(requests.len(), 1);
        let body: Value = serde_json::from_str(requests[0]["body"]["text"].as_str().unwrap()).unwrap();
        let options = &body["platforms"][0]["platformSpecificData"];
        assert_eq!(body["content"], "Cap");
        assert_eq!(options["shareToFeed"], true);
        assert_eq!(
            options["trialParams"],
            if trial {
                json!({"graduationStrategy":"SS_PERFORMANCE"})
            } else {
                Value::Null
            }
        );
        let target = rows(outcome, "video_targets")[0];
        assert_eq!(options.get("trialParams").is_some(), trial);
        assert_eq!(target.contains("instagramTrial"), choice.is_some(), "{target}");
        assert!(target.contains("text:'published'"), "{target}");
    }
}

#[test]
fn an_unconfirmed_trial_stays_in_verification_without_a_second_send() {
    let base = rust_only(Value::Null);
    let scenario = base["scenarios"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "zernio publication without a platform link waits and is never sent again")
        .unwrap();
    let mut spec = rust_only(json!([scenario]));
    let steps = spec["scenarios"][0]["steps"].as_array_mut().unwrap();
    let first_cycle = steps.iter().position(|step| step["call"] == "cycle").unwrap();
    steps.insert(first_cycle, json!({"sql":
        "UPDATE video_targets SET metadata_json = json_set(metadata_json,'$.instagramTrial',json('true')) WHERE id = 1"
    }));
    let outcome = &support::rust_side(&spec, call, &format!("trial-verify-{}", std::process::id()))[0];
    assert_eq!(outcome["requests"].as_array().unwrap().len(), 1);
    let target = rows(outcome, "video_targets")[0];
    assert!(
        target.contains("instagramTrial") && target.contains("text:'verification_required'"),
        "{target}"
    );
}

#[test]
fn abandoned_family_uploads_expire_after_seven_days() {
    let paths = json!([
        "video-media/orphan.jpg",
        "video-media/attached.jpg",
        "video-media/reusable.jpg"
    ]);
    let spec = rust_only(json!([{
        "name": "family upload retention",
        "files": {
            "video-media/orphan.jpg": {"fill":"A", "size":1},
            "video-media/attached.jpg": {"fill":"B", "size":1},
            "video-media/reusable.jpg": {"fill":"C", "size":1}
        },
        "steps": [
            {"call":"asset","args":[1,"video-media/orphan.jpg","image","sha1"]},
            {"call":"asset","args":[2,"video-media/attached.jpg","image","sha2"]},
            {"call":"asset","args":[3,"video-media/reusable.jpg","image","sha3"]},
            {"sql":"UPDATE studio_media_assets SET source = 'family_upload' WHERE id IN (1, 2)"},
            {"sql":"INSERT INTO drafts (id, actor_id, status, targets_json, created_at, updated_at) VALUES (9, 42, 'draft', '{}', '2026-03-01T10:00:00.000Z', '2026-03-01T10:00:00.000Z'); INSERT INTO post_locales (draft_id, locale, media_json, updated_at) VALUES (9, 'ru', '[{\"assetId\":2}]', '2026-03-01T10:00:00.000Z')"},
            {"clock":"2026-03-08T09:59:59.999Z"},
            {"call":"prune"},
            {"call":"exists", "args":paths.clone()},
            {"clock":"2026-03-08T10:00:00.000Z"},
            {"call":"prune"},
            {"call":"exists", "args":paths}
        ]
    }]));
    let outcome = &support::rust_side(&spec, call, &format!("family-upload-retention-{}", std::process::id()))[0];
    assert_eq!(outcome["results"][4]["result"], json!([true, true, true]));
    assert_eq!(outcome["results"][6]["result"], json!([false, true, true]));
    assert_eq!(rows(outcome, "studio_media_assets").len(), 2);
}

/// Deliberate deviation: after a YouTube upload lost its answer, the goldens
/// still run the due publish job, which failed with "upload has not completed
/// yet" and wrote the target back to `scheduled` — the state an operator
/// retries into a second upload. Rust leaves the target held for verification
/// and completes the publish job without touching it.
#[test]
fn a_publish_job_leaves_a_target_held_for_verification_alone() {
    let base = rust_only(Value::Null);
    let mut scenario = base["scenarios"]
        .as_array()
        .unwrap()
        .iter()
        .find(|scenario| scenario["name"] == "youtube upload loses its answer twice and waits for verification")
        .unwrap()
        .clone();
    // The same draft with its publish job due in the same cycle.
    for step in scenario["steps"].as_array_mut().unwrap() {
        if let Some(sql) = step["sql"].as_str()
            && sql.starts_with("INSERT INTO video_jobs")
            && sql.contains("'publish'")
        {
            step["sql"] = sql
                .replace("'2026-03-01T11:00:00.000Z'", "'2026-03-01T09:59:30.000Z'")
                .into();
        }
    }
    let spec = rust_only(json!([scenario]));
    let outcome = &support::rust_side(&spec, call, &format!("rust-video-only-{}", std::process::id()))[0];
    let jobs = rows(outcome, "video_jobs");
    assert!(jobs[0].contains("text:'verification_required'"), "{jobs:?}");
    assert!(
        jobs[1].contains("text:'publish'") && jobs[1].contains("text:'completed'"),
        "{jobs:?}"
    );
    let targets = rows(outcome, "video_targets");
    assert!(targets[0].contains("text:'verification_required'"), "{targets:?}");
    assert!(
        !targets[0].contains("YouTube upload has not completed yet"),
        "{targets:?}"
    );
    assert_eq!(outcome["unusedResponses"], 0);
    assert_eq!(outcome["requests"].as_array().unwrap().len(), 5);
}
