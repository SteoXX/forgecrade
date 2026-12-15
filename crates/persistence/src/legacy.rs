//! Version-one backup digest. The order of object members forms part of the
//! original JSON.stringify contract, independently of SQLite page layout.
use crate::{Store, StoreError, sha256};
use forgecrade_domain::{
    AttemptRecord, ProjectView, WorkGate, WorkHold, WorkMode, WorkPlan, WorkflowStatus,
};

// Property insertion order of the v1 intake reducer, independent of the
// current desktop wire format. Optional fields were absent until set.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct V1Workflow<'a> {
    mode: WorkMode,
    plan: &'a WorkPlan,
    attempts: &'a [AttemptRecord],
    launch_version: u64,
    started_at: u64,
    status: WorkflowStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    gate: Option<WorkGate>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pending_delivery: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<WorkHold>,
}
use rusqlite::Connection;

fn rows(db: &Connection, sql: &str) -> Result<String, StoreError> {
    Ok(db.query_row(sql, [], |row| row.get(0))?)
}

fn state(view: &ProjectView) -> Result<String, StoreError> {
    // The intake reducer inserted these fields in a different order than
    // the request decoder. Preserve absent optional fields.
    let mut runs = Vec::new();
    for run in &view.runs {
        let mut fields = Vec::new();
        macro_rules! field {
            ($name:ident) => {
                fields.push(format!(
                    r#""{}":{}"#,
                    stringify!($name),
                    serde_json::to_string(&run.$name)?
                ))
            };
        }
        field!(branch);
        field!(sha);
        fields.push(format!(
            r#""request":{}"#,
            serde_json::to_string(&run.request.request)?
        ));
        field!(criteria);
        field!(priority);
        field!(seconds);
        field!(question);
        field!(profile);
        field!(id);
        field!(configuration);
        field!(at);
        field!(answers);
        field!(status);
        field!(pending);
        if run.planning.is_some() {
            field!(planning);
        }
        if run.selection.is_some() {
            field!(selection);
        }
        if run.proposal.is_some() {
            field!(proposal);
        }
        if let Some(flow) = &run.workflow {
            let legacy = V1Workflow {
                mode: flow.mode,
                plan: &flow.plan,
                attempts: &flow.attempts,
                launch_version: flow.launch_version,
                started_at: flow.started_at,
                status: flow.status(),
                gate: flow.gate(),
                pending_delivery: flow.pending_delivery(),
                reason: flow.reason(),
            };
            fields.push(format!(r#""workflow":{}"#, serde_json::to_string(&legacy)?));
        }
        if run.authorization.is_some() {
            field!(authorization);
        }
        if run.result.is_some() {
            field!(result);
        }
        runs.push(format!("{{{}}}", fields.join(",")));
    }
    Ok(format!(
        r#"{{"id":{},"name":{},"version":{},"profile":{},"runs":[{}],"audit":{}}}"#,
        serde_json::to_string(&view.id)?,
        serde_json::to_string(&view.name)?,
        view.version,
        serde_json::to_string(&view.profile)?,
        runs.join(","),
        serde_json::to_string(&view.audit)?
    ))
}

impl Store {
    /// Compute the legacy logical digest on a private validated restore copy.
    ///
    /// # Errors
    /// Propagates invalid projections, missing rows and serialization errors.
    pub fn legacy_fingerprint(&mut self) -> Result<String, StoreError> {
        let mut registry = self.projects()?;
        registry.sort_by_key(|r| r.id.to_string());
        let mut intake = Vec::new();
        for record in registry {
            let view = self.read_project(
                record.root.ok_or(StoreError::Invalid("missing scope"))?,
                record.id,
            )?;
            let item:String=self.connection.query_row(
                "SELECT json_object('entry',json_object('id',id,'name',name,'at',at,'identity',identity),
                  'events',json((SELECT json_group_array(json_object('version',version,'at',at,'data',json(body))) FROM
                    (SELECT * FROM project_events WHERE project=?1 ORDER BY version))),
                  'state',json(?2)) FROM project_registry WHERE id=?1",
                [record.id.to_string(),state(&view)?],|row|row.get(0))?;
            intake.push(item);
        }
        let intake = intake.join(",");
        let db = &self.connection;
        crate::fixture_run::validate_journals(db)?;
        let projects = rows(db, include_str!("legacy_projects.sql"))?;
        let task = serde_json::to_string(&self.task_state()?.events)?;
        // PlanJournal and ProjectJournal persisted the schema-decoded bodies
        // in contract order. The restore has already replayed both streams.
        let events = rows(
            db,
            "SELECT json_group_array(json(body)) FROM (SELECT body FROM plan_events ORDER BY sequence)",
        )?;
        let receipts = rows(
            db,
            "SELECT json_group_array(json_object('project',project,'key',key,'run',run,'hash',hash)) FROM (SELECT * FROM operations ORDER BY project,key)",
        )?;
        let keys = rows(
            db,
            "SELECT json_group_array(json_object('key',key,'hash',hash)) FROM (SELECT * FROM task_events ORDER BY sequence)",
        )?;
        let registry = rows(
            db,
            "SELECT json_group_array(json_object('id',id,'name',name,'at',at,'identity',identity,'root',root,'key',key)) FROM (SELECT * FROM project_registry ORDER BY id)",
        )?;
        Ok(sha256(format!(
            r#"{{"projects":{projects},"task":{{"projectId":"atlas-toy","runId":"run-001","task":"write-evidence","attempt":1,"branch":"factory/m2/task","schema":1,"events":{task}}},"events":{events},"receipts":{receipts},"keys":{keys},"registry":{registry},"intake":[{intake}]}}"#
        )))
    }
}

#[test]
fn version_one_reference_fingerprints() -> Result<(), StoreError> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(&dir.path().join("synthetic.sqlite"))?;
    // Generated by the original temporaryBackup().restore() for each prefix.
    assert_eq!(
        db.legacy_fingerprint()?,
        "b69b80c3eb06fa673f9d5b3e0b325308f4a4f8e81cff4fab944ed2cd8274e0bc"
    );
    db.connection.execute("INSERT INTO project_registry(id,root,name,identity,at,key) VALUES('00000000-0000-4000-8000-000000000001',?1,'demo',?2,100,'00000000-0000-4000-8000-000000000002')",["1".repeat(64),"2".repeat(64)])?;
    assert_eq!(
        db.legacy_fingerprint()?,
        "371f9e0dae03c4179c8925fdc85efaebf8852b44ef01865ee5c7f2d8a42bd9be"
    );
    db.connection.execute(
        "INSERT INTO task_events(sequence,body,key,hash) VALUES(1,?1,NULL,NULL)",
        [format!(
            r#"{{"status":"registered","runtime":"fixture","baseSha":"{}","at":100,"sequence":1}}"#,
            "3".repeat(40)
        )],
    )?;
    assert_eq!(
        db.legacy_fingerprint()?,
        "c9915236b1e7013c41eed519421ae144c37136a1ae189ab4900fe560e1a8846b"
    );
    Ok(())
}
