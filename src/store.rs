//! SQLite storage. Every public call is one transaction: it checks the workflow version,
//! stores the facts and the next value, and changes the effects, or it changes nothing.

use crate::access::{Caller, Capability, Principal, capability_for};
use crate::workflow::engine::{self, Refused};
use crate::workflow::model::*;
use crate::workflow::policy::ProjectPolicy;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::time::Duration;

/// One entry per schema version. Never edit an entry that was released.
const MIGRATIONS: &[&str] = &[include_str!("migrations/001.sql")];
/// "agtl": identifies the file, so that another SQLite database is never changed.
const APPLICATION_ID: i64 = 0x6167_746c;

#[derive(Debug)]
pub enum StoreError {
    /// The workflow does not exist, or the caller may not know that it exists.
    NotFound,
    NotPermitted,
    Refused(&'static str),
    /// The same idempotency key was used with other arguments.
    KeyConflict,
    /// Another workflow owns the worktree.
    Owned,
    NewerDatabase {
        found: usize,
        supported: usize,
    },
    ForeignDatabase,
    Corrupt(String),
    Sqlite(rusqlite::Error),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => write!(f, "the workflow is not available"),
            Self::NotPermitted => write!(f, "the caller may not do this"),
            Self::Refused(why) => write!(f, "refused: {why}"),
            Self::KeyConflict => write!(f, "the idempotency key has other arguments"),
            Self::Owned => write!(f, "another workflow owns the worktree"),
            Self::NewerDatabase { found, supported } => write!(
                f,
                "the database has schema version {found}, and this program supports {supported}"
            ),
            Self::ForeignDatabase => write!(f, "the file is not an agentctl database"),
            Self::Corrupt(what) => write!(f, "the stored {what} cannot be read"),
            Self::Sqlite(error) => write!(f, "SQLite: {error}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl From<Refused> for StoreError {
    fn from(Refused(why): Refused) -> Self {
        Self::Refused(why)
    }
}

type Result<T> = std::result::Result<T, StoreError>;

pub struct Store {
    connection: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        Self::prepare(Connection::open(path)?, MIGRATIONS)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::prepare(Connection::open_in_memory()?, MIGRATIONS)
    }

    fn prepare(mut connection: Connection, migrations: &[&str]) -> Result<Self> {
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.pragma_update(None, "foreign_keys", true)?;
        migrate(&mut connection, migrations)?;
        Ok(Self { connection })
    }

    /// A write lock from the start, so two callers never decide on the same version.
    fn begin(&mut self) -> Result<Transaction<'_>> {
        let behavior = TransactionBehavior::Immediate;
        Ok(self.connection.transaction_with_behavior(behavior)?)
    }

    /// Admits a request. The same key with the same arguments returns the same workflow.
    pub fn admit(
        &mut self,
        principal: &Principal,
        idempotency_key: &str,
        admission: Admission,
        policy: ProjectPolicy,
    ) -> Result<Workflow> {
        if !principal.may(Capability::Admit, &admission.project_id, None) {
            return Err(StoreError::NotPermitted);
        }
        let arguments = digest(&(&admission, &policy));
        let tx = self.begin()?;
        let command = params![principal.name, admission.project_id, idempotency_key];
        let stored: Option<(String, String)> = tx
            .query_row(
                "SELECT argument_digest, outcome FROM commands
                 WHERE principal = ?1 AND project_id = ?2 AND operation = 'admit'
                   AND idempotency_key = ?3",
                command,
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((digest, workflow_id)) = stored {
            return if digest == arguments {
                load(&tx, &workflow_id)
            } else {
                Err(StoreError::KeyConflict)
            };
        }
        let id = admission.workflow_id.clone();
        let exists: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM workflows WHERE workflow_id = ?1)",
            [&id],
            |row| row.get(0),
        )?;
        if exists {
            return Err(StoreError::Refused("the workflow ID is in use"));
        }
        let owned: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM ownership WHERE runtime_id = ?1 AND worktree_id = ?2)",
            [&admission.runtime_id, &admission.worktree_id],
            |row| row.get(0),
        )?;
        if owned {
            return Err(StoreError::Owned);
        }
        let ledger = load_history(&tx, &admission.repository_key())?;
        let workflow = engine::admit(admission, policy, ledger)?.workflow;
        tx.execute(
            "INSERT INTO workflows VALUES (?1, ?2, ?3, '', 0, NULL, NULL, '', 0, 0, '')",
            params![
                id,
                workflow.admission.project_id,
                workflow.admission.repository_key()
            ],
        )?;
        tx.execute(
            "INSERT INTO ownership VALUES (?1, ?2, ?3)",
            [
                &workflow.admission.runtime_id,
                &workflow.admission.worktree_id,
                &id,
            ],
        )?;
        let mut before = workflow.clone();
        before.version = 0;
        before.ledger.effects.clear();
        save(&tx, &before, &workflow)?;
        tx.execute(
            "INSERT INTO commands VALUES (?1, ?2, 'admit', ?3, ?4, ?5)",
            params![
                principal.name,
                workflow.admission.project_id,
                idempotency_key,
                arguments,
                id
            ],
        )?;
        tx.commit()?;
        Ok(workflow)
    }

    pub fn load(&mut self, principal: &Principal, workflow_id: &str) -> Result<Workflow> {
        let tx = self.begin()?;
        authorized(&tx, principal, Capability::Observe, workflow_id)
    }

    /// Applies the facts of one observation.
    pub fn observe(
        &mut self,
        principal: &Principal,
        workflow_id: &str,
        observation: &Observation,
    ) -> Result<Decision> {
        let tx = self.begin()?;
        let before = authorized(&tx, principal, Capability::Observe, workflow_id)?;
        permit_facts(principal, &before, observation)?;
        let decision = commit(&tx, &before, engine::decide(&before, observation))?;
        tx.commit()?;
        Ok(decision)
    }

    /// Step 1 of an effect. The observation is the read of the sources just before the claim.
    pub fn claim(
        &mut self,
        principal: &Principal,
        workflow_id: &str,
        observation: &Observation,
    ) -> Result<Option<Effect>> {
        let tx = self.begin()?;
        let before = authorized(&tx, principal, Capability::Effects, workflow_id)?;
        permit_facts(principal, &before, observation)?;
        let decision = commit(&tx, &before, engine::decide(&before, observation))?;
        let workflow = decision.workflow;
        let project = &workflow.admission.project_id;
        let writes_tickets = principal.may(Capability::WriteTicket, project, Some(workflow_id));

        let merge_known = observation.merge != MergeRead::Unknown;
        let mut claimed = None;
        for effect in engine::claimable(&workflow) {
            // It stays planned for a caller with the authority.
            if matches!(effect.intent, Intent::WriteTicket { .. }) && !writes_tickets {
                continue;
            }
            let readable = merge_known || !engine::needs_merge_state(&workflow, effect);
            if readable && !free(&tx, workflow_id, effect)? {
                continue;
            }
            let next = engine::claim(&workflow, effect.sequence, merge_known);
            let next = commit(&tx, &workflow, next)?;
            if readable {
                for scope in &effect.scopes {
                    tx.execute(
                        "INSERT INTO effect_locks VALUES (?1, ?2)",
                        params![scope, effect_id(workflow_id, effect.sequence)],
                    )?;
                }
                claimed = next
                    .workflow
                    .ledger
                    .effects
                    .into_iter()
                    .find(|next| next.sequence == effect.sequence);
            }
            break;
        }
        tx.commit()?;
        Ok(claimed)
    }

    /// Step 3 of an effect, or step 4 if the result is unknown.
    pub fn settle(
        &mut self,
        principal: &Principal,
        workflow_id: &str,
        sequence: u64,
        result: &EffectResult,
    ) -> Result<Decision> {
        let tx = self.begin()?;
        let before = authorized(&tx, principal, Capability::Effects, workflow_id)?;
        let decision = engine::settle_effect(&before, sequence, result)?;
        let decision = commit(&tx, &before, decision)?;
        tx.commit()?;
        Ok(decision)
    }

    /// Treats every claimed effect as unknown. Call it before the first claim of a process.
    pub fn recover(&mut self, principal: &Principal, workflow_id: &str) -> Result<Workflow> {
        let tx = self.begin()?;
        let before = authorized(&tx, principal, Capability::Effects, workflow_id)?;
        let decision = commit(&tx, &before, engine::recover(&before))?;
        tx.commit()?;
        Ok(decision.workflow)
    }

    /// The reviewer who raised a finding withdraws it with a reason. The trusted entry point
    /// names the reviewer session, so a caller cannot act for another one.
    pub fn withdraw(
        &mut self,
        principal: &Principal,
        finding_id: &str,
        reason: &str,
        at: Option<u64>,
    ) -> Result<()> {
        let tx = self.begin()?;
        let stored: Option<String> = tx
            .query_row(
                "SELECT value FROM findings WHERE finding_id = ?1",
                [finding_id],
                |row| row.get(0),
            )
            .optional()?;
        let mut finding: SourceFinding = decode(&stored.ok_or(StoreError::NotFound)?, "finding")?;
        let project = load(&tx, &finding.workflow)?.admission.project_id;
        let raised = matches!(&principal.caller, Caller::Reviewer { dispatch }
            if *dispatch == finding.reviewer && principal.project_id == project);
        if !raised {
            let visible = principal.may(Capability::Observe, &project, Some(&finding.workflow));
            return Err(if visible {
                StoreError::NotPermitted
            } else {
                StoreError::NotFound
            });
        }
        if reason.trim().is_empty() {
            return Err(StoreError::Refused("a withdrawal needs a reason"));
        }
        if finding.withdrawn.is_none() {
            let before = load_history(&tx, &finding.repository)?;
            finding.withdrawn = Some(reason.to_owned());
            save_finding(&tx, &finding)?;
            let withdrawn = Move {
                at,
                now: false,
                before,
                after: load_history(&tx, &finding.repository)?,
            };
            notify(&tx, &finding.repository, None, &[withdrawn])?;
        }
        tx.commit()?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// Migrations

/// Applies the missing migrations in one transaction, so a failure leaves the old version.
fn migrate(connection: &mut Connection, migrations: &[&str]) -> Result<()> {
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let found: usize = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let application: i64 = tx.pragma_query_value(None, "application_id", |row| row.get(0))?;
    let objects: i64 = tx.query_row("SELECT count(*) FROM sqlite_schema", [], |row| row.get(0))?;
    let empty = found == 0 && application == 0 && objects == 0;
    if !empty && application != APPLICATION_ID {
        return Err(StoreError::ForeignDatabase);
    }
    if found > migrations.len() {
        return Err(StoreError::NewerDatabase {
            found,
            supported: migrations.len(),
        });
    }
    if found == migrations.len() {
        return Ok(());
    }
    for migration in &migrations[found..] {
        tx.execute_batch(migration)?;
    }
    tx.pragma_update(None, "application_id", APPLICATION_ID)?;
    tx.pragma_update(None, "user_version", migrations.len())?;
    tx.commit()?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Access

/// A workflow outside the scope of the caller looks like a missing one.
fn authorized(
    tx: &Transaction<'_>,
    principal: &Principal,
    capability: Capability,
    workflow_id: &str,
) -> Result<Workflow> {
    let workflow = load(tx, workflow_id)?;
    let project = &workflow.admission.project_id;
    if principal.may(capability, project, Some(workflow_id)) {
        Ok(workflow)
    } else {
        Err(StoreError::NotFound)
    }
}

fn permit_facts(
    principal: &Principal,
    workflow: &Workflow,
    observation: &Observation,
) -> Result<()> {
    let project = &workflow.admission.project_id;
    let id = Some(workflow.admission.workflow_id.as_str());
    let permitted = observation
        .facts
        .iter()
        .all(|fact| principal.may(capability_for(fact), project, id));
    if permitted {
        Ok(())
    } else {
        Err(StoreError::NotPermitted)
    }
}

// ---------------------------------------------------------------------------------------------
// Reading

fn encode(value: &impl Serialize) -> Result<String> {
    serde_json::to_string(value).map_err(|_| StoreError::Corrupt("value".into()))
}

fn decode<T: DeserializeOwned>(text: &str, what: &str) -> Result<T> {
    serde_json::from_str(text).map_err(|_| StoreError::Corrupt(what.into()))
}

/// The text form of a unit variant, for a column that people and constraints read.
fn tag(value: &impl Serialize) -> Result<String> {
    Ok(encode(value)?.trim_matches('"').to_owned())
}

fn effect_id(workflow_id: &str, sequence: u64) -> String {
    format!("{workflow_id}:{sequence}")
}

fn line_name(line: &Line) -> String {
    match line {
        Line::Pr(number) => number.to_string(),
        Line::Artifact(workflow) => format!("artifact:{workflow}"),
    }
}

fn load(tx: &Transaction<'_>, workflow_id: &str) -> Result<Workflow> {
    let value: Option<String> = tx
        .query_row(
            "SELECT value FROM workflows WHERE workflow_id = ?1",
            [workflow_id],
            |row| row.get(0),
        )
        .optional()?;
    let mut workflow: Workflow = decode(&value.ok_or(StoreError::NotFound)?, "workflow")?;
    let mut ledger = load_history(tx, &workflow.admission.repository_key())?;

    let mut facts = tx.prepare(
        "SELECT fact_key, payload_digest, outcome, version, at FROM facts WHERE workflow_id = ?1",
    )?;
    let mut rows = facts.query([workflow_id])?;
    while let Some(row) = rows.next()? {
        let outcome: String = row.get(2)?;
        let recorded = Recorded {
            digest: row.get(1)?,
            outcome: decode(&format!("\"{outcome}\""), "fact outcome")?,
            version: row.get(3)?,
            at: row.get(4)?,
        };
        ledger.facts.insert(row.get(0)?, recorded);
    }

    let mut effects =
        tx.prepare("SELECT value FROM effects WHERE workflow_id = ?1 ORDER BY sequence")?;
    let mut rows = effects.query([workflow_id])?;
    while let Some(row) = rows.next()? {
        let value: String = row.get(0)?;
        ledger.effects.push(decode(&value, "effect")?);
    }
    workflow.ledger = ledger;
    Ok(workflow)
}

// ponytail: loads the whole history of one repository; select by path when that gets slow.
fn load_history(tx: &Transaction<'_>, repository: &str) -> Result<Ledger> {
    let mut lines = BTreeMap::new();
    let mut statement = tx.prepare("SELECT value FROM pr_reviews WHERE repository = ?1")?;
    let mut rows = statement.query([repository])?;
    while let Some(row) = rows.next()? {
        let value: String = row.get(0)?;
        let (line, record): (Line, LineRecord) = decode(&value, "PR history")?;
        lines.insert(line, record);
    }
    Ok(Ledger {
        lines,
        findings: load_findings(tx, repository)?,
        ..Ledger::default()
    })
}

fn load_findings(
    tx: &Transaction<'_>,
    repository: &str,
) -> Result<BTreeMap<String, SourceFinding>> {
    let mut findings = BTreeMap::new();
    let mut statement = tx.prepare("SELECT value FROM findings WHERE repository = ?1")?;
    let mut rows = statement.query([repository])?;
    while let Some(row) = rows.next()? {
        let value: String = row.get(0)?;
        let finding: SourceFinding = decode(&value, "finding")?;
        findings.insert(finding.id.clone(), finding);
    }
    Ok(findings)
}

// ---------------------------------------------------------------------------------------------
// Writing

/// Saves a decision and tells the other open candidates about changed findings and PRs.
fn commit(tx: &Transaction<'_>, before: &Workflow, mut decision: Decision) -> Result<Decision> {
    save(tx, before, &decision.workflow)?;
    if !decision.moves.is_empty() {
        let repository = before.admission.repository_key();
        let id = &before.admission.workflow_id;
        notify(tx, &repository, Some(id), &decision.moves)?;
        // What the others did can change the inputs of this workflow in turn.
        decision.workflow = load(tx, id)?;
    }
    Ok(decision)
}

/// Computes the decision inputs of every other open candidate again. Each one gets the date of
/// the first change that affects it, and can pass the change on to the workflows behind it.
fn notify(
    tx: &Transaction<'_>,
    repository: &str,
    except: Option<&str>,
    moves: &[Move],
) -> Result<()> {
    let mut statement = tx.prepare(
        "SELECT workflow_id FROM workflows
         WHERE repository = ?1 AND phase NOT IN ('Completed', 'Cancelled') ORDER BY workflow_id",
    )?;
    let ids: Vec<String> = statement
        .query_map([repository], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in ids.iter().filter(|id| Some(id.as_str()) != except) {
        let workflow = load(tx, id)?;
        let candidate = workflow.candidate.iter();
        let approved = workflow.approvals.iter().chain(&workflow.offers);
        let candidates: Vec<_> = candidate.chain(approved.map(|a| &a.candidate)).collect();
        let affects = |change: &&Move| {
            let judge = |history: &Ledger, candidate: &Candidate| {
                let mut w = workflow.clone();
                w.ledger.findings.clone_from(&history.findings);
                w.ledger.lines.clone_from(&history.lines);
                w.candidate = Some(candidate.clone());
                w.evidence_digest()
            };
            let undoes = !change.now || workflow.delivery.is_none();
            let mut candidates = candidates.iter();
            undoes && candidates.any(|c| judge(&change.before, c) != judge(&change.after, c))
        };
        let Some(at) = moves.iter().filter(affects).map(|change| change.at).min() else {
            continue;
        };
        let revision = digest(&(workflow.version, workflow.evidence_digest()));
        let observation = Observation {
            facts: vec![Fact {
                at,
                body: Body::FindingsChanged { revision },
            }],
            // The merge state of the other PR was not read, so an approval waits for it.
            merge: MergeRead::Unknown,
        };
        let next = engine::decide(&workflow, &observation);
        commit(tx, &workflow, next)?;
    }
    Ok(())
}

/// Whether no lock and no earlier conflicting effect blocks this one.
// ponytail: an effect of a workflow with a hold also keeps its place in the queue.
fn free(tx: &Transaction<'_>, workflow_id: &str, effect: &Effect) -> Result<bool> {
    for scope in &effect.scopes {
        let locked: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM effect_locks WHERE scope = ?1)",
            [scope],
            |row| row.get(0),
        )?;
        if locked {
            return Ok(false);
        }
    }
    let mut earlier = tx.prepare(
        "SELECT value FROM effects WHERE state = 'planned'
         AND queue < (SELECT queue FROM effects WHERE effect_id = ?1)",
    )?;
    let mut rows = earlier.query([effect_id(workflow_id, effect.sequence)])?;
    while let Some(row) = rows.next()? {
        let value: String = row.get(0)?;
        let other: Effect = decode(&value, "effect")?;
        if !other.scopes.is_disjoint(&effect.scopes) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Writes the difference between two values of one workflow.
fn save(tx: &Transaction<'_>, before: &Workflow, after: &Workflow) -> Result<()> {
    if before == after {
        return Ok(());
    }
    let id = &after.admission.workflow_id;
    let repository = after.admission.repository_key();
    let changed = tx.execute(
        "UPDATE workflows SET phase = ?3, version = ?4, binding_digest = ?5, evidence_digest = ?6,
             policy_digest = ?7, attempts_used = ?8, rounds_used = ?9, value = ?10
         WHERE workflow_id = ?1 AND version = ?2",
        params![
            id,
            before.version,
            tag(&after.phase)?,
            after.version,
            after.binding_digest(),
            after.evidence_digest(),
            digest(&after.policy),
            after.attempts_used,
            after.rounds_used,
            encode(after)?,
        ],
    )?;
    if changed != 1 {
        return Err(StoreError::Refused("the workflow changed in the meantime"));
    }

    for (key, recorded) in &after.ledger.facts {
        if before.ledger.facts.get(key) != Some(recorded) {
            tx.execute(
                "INSERT INTO facts VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT DO UPDATE SET payload_digest = excluded.payload_digest,
                     outcome = excluded.outcome, version = excluded.version, at = excluded.at",
                params![
                    id,
                    key,
                    recorded.digest,
                    tag(&recorded.outcome)?,
                    recorded.version,
                    recorded.at
                ],
            )?;
        }
    }

    for effect in &after.ledger.effects {
        let old = before
            .ledger
            .effects
            .iter()
            .find(|old| old.sequence == effect.sequence);
        if old == Some(effect) {
            continue;
        }
        let effect_id = effect_id(id, effect.sequence);
        tx.execute(
            "INSERT INTO effects (effect_id, workflow_id, sequence, state, value)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (effect_id) DO UPDATE SET state = excluded.state, value = excluded.value",
            params![
                effect_id,
                id,
                effect.sequence,
                tag(&effect.state)?,
                encode(effect)?
            ],
        )?;
        if !effect.state.unsettled() {
            tx.execute("DELETE FROM effect_locks WHERE effect_id = ?1", [effect_id])?;
        }
    }

    for (line, record) in &after.ledger.lines {
        if before.ledger.lines.get(line) != Some(record) {
            tx.execute(
                "INSERT INTO pr_reviews VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT DO UPDATE SET reviewer_floor = excluded.reviewer_floor,
                     active_workflow = excluded.active_workflow, value = excluded.value",
                params![
                    repository,
                    line_name(line),
                    record.floor,
                    record.active_workflow,
                    encode(&(line, record))?
                ],
            )?;
        }
    }

    for (key, finding) in &after.ledger.findings {
        if before.ledger.findings.get(key) != Some(finding) {
            save_finding(tx, finding)?;
        }
    }
    for round in &after.rounds {
        let old = before.rounds.iter().find(|old| old.number == round.number);
        for (index, active) in round.history.iter().enumerate() {
            if old.and_then(|old| old.history.get(index)) != Some(active) {
                save_answers(tx, id, &repository, active)?;
            }
        }
    }

    for (subject, checks) in &after.checks {
        let old = before.checks.get(subject);
        for (check, state) in checks {
            if old.and_then(|old| old.get(check)) != Some(state) {
                save_evidence(tx, after, subject, check, state)?;
            }
        }
    }

    if before.delivery != after.delivery
        && let Some(delivery) = &after.delivery
    {
        let (repository, pull_request, artifact) = match delivery {
            Delivery::Merge { merge, .. } => {
                (Some(&merge.repository), Some(merge.pull_request), None)
            }
            Delivery::Artifact { digest, .. } => (None, None, Some(digest)),
        };
        tx.execute(
            "INSERT INTO deliveries VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (workflow_id) DO UPDATE SET value = excluded.value",
            params![id, repository, pull_request, artifact, encode(delivery)?],
        )?;
    }
    if after.phase.terminal() {
        tx.execute("DELETE FROM ownership WHERE workflow_id = ?1", [id])?;
    }
    Ok(())
}

fn save_evidence(
    tx: &Transaction<'_>,
    workflow: &Workflow,
    subject: &str,
    check: &str,
    state: &CheckState,
) -> Result<()> {
    let subject = format!("{}:{subject}", workflow.admission.repository_key());
    for (job, result) in &state.jobs {
        let log = result.report.as_ref().and_then(|report| report.log.clone());
        tx.execute(
            "INSERT INTO evidence VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT DO UPDATE SET status = excluded.status, log = excluded.log",
            params![
                workflow.admission.project_id,
                subject,
                check,
                state.run,
                state.attempt,
                job,
                tag(&result.status)?,
                log
            ],
        )?;
    }
    Ok(())
}

/// Stores exactly the answers that the verdicts of an ended round give now.
fn save_answers(
    tx: &Transaction<'_>,
    workflow: &str,
    repository: &str,
    active: &ActiveRound,
) -> Result<()> {
    let (line, change) = &active.judged;
    tx.execute(
        "DELETE FROM finding_answers WHERE workflow_id = ?1 AND round = ?2 AND recheck = ?3",
        params![workflow, active.number, active.rechecks],
    )?;
    for slot in &active.slots {
        let answers = slot.verdict.iter().flat_map(|verdict| &verdict.answers);
        for (finding, answer) in answers.filter(|(id, _)| active.must_answer.contains(*id)) {
            tx.execute(
                "INSERT INTO finding_answers VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    finding,
                    workflow,
                    active.number,
                    active.rechecks,
                    slot.slot,
                    repository,
                    line_name(line),
                    change.head,
                    active.binding,
                    active.evidence,
                    encode(answer)?
                ],
            )?;
        }
    }
    Ok(())
}

fn save_finding(tx: &Transaction<'_>, finding: &SourceFinding) -> Result<()> {
    tx.execute(
        "INSERT INTO findings VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT DO UPDATE SET withdrawn = excluded.withdrawn, value = excluded.value",
        params![
            finding.id,
            finding.repository,
            finding.class,
            finding.withdrawn.is_some(),
            encode(finding)?
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(connection: &Connection) -> (usize, i64) {
        let version = connection.pragma_query_value(None, "user_version", |row| row.get(0));
        let tables = connection.query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0));
        (version.unwrap(), tables.unwrap())
    }

    #[test]
    fn a_failed_migration_rolls_back_to_the_old_version_and_can_run_again() {
        let mut connection = Connection::open_in_memory().unwrap();
        migrate(&mut connection, MIGRATIONS).unwrap();
        let before = version(&connection);
        assert_eq!(before.0, 1);

        // The first statement works. The second one fails, so the first must not stay.
        let broken = "CREATE TABLE extra (id INTEGER); INSERT INTO missing VALUES (1);";
        let failed = migrate(&mut connection, &[MIGRATIONS[0], broken]);
        assert!(matches!(failed, Err(StoreError::Sqlite(_))), "{failed:?}");
        assert_eq!(version(&connection), before);

        let repaired = "CREATE TABLE extra (id INTEGER);";
        migrate(&mut connection, &[MIGRATIONS[0], repaired]).unwrap();
        assert_eq!(version(&connection), (2, before.1 + 1));
    }

    #[test]
    fn a_failed_first_migration_leaves_an_empty_database() {
        let mut connection = Connection::open_in_memory().unwrap();
        let broken = format!("{} SELECT broken;", MIGRATIONS[0]);
        assert!(migrate(&mut connection, &[&broken]).is_err());
        assert_eq!(version(&connection), (0, 0));
        migrate(&mut connection, MIGRATIONS).unwrap();
    }

    #[test]
    fn a_newer_or_foreign_database_is_refused_without_a_change() {
        let mut newer = Connection::open_in_memory().unwrap();
        migrate(&mut newer, MIGRATIONS).unwrap();
        newer.pragma_update(None, "user_version", 9).unwrap();
        let refused = migrate(&mut newer, MIGRATIONS);
        assert!(matches!(
            refused,
            Err(StoreError::NewerDatabase {
                found: 9,
                supported: 1
            })
        ));
        assert_eq!(version(&newer).0, 9);

        let mut foreign = Connection::open_in_memory().unwrap();
        foreign.execute_batch("CREATE TABLE notes (id)").unwrap();
        let refused = migrate(&mut foreign, MIGRATIONS);
        assert!(matches!(refused, Err(StoreError::ForeignDatabase)));
        assert_eq!(version(&foreign), (0, 1));
    }
}
