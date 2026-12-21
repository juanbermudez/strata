//! Project files, per-scene revision journals and the live play session.
//!
//! Files are the source of truth. Every tool call that reads a scene first
//! compares the files on disk with the journal head; a difference becomes an
//! `external edit` revision. The journal under `.strata/` lets a fresh
//! process (`strata tool`) rebuild the exact revision numbers an MCP session
//! sees.

use std::{
    collections::BTreeMap,
    fs,
    path::{Component, Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use strata_observe::{DiagCode, QueryEngine};
use strata_world::{
    scene::diff_docs, BehaviorDef, FateRecord, InputFate, PatchOutcome, ReplayTape,
    RevisionHistory, SceneDoc, SceneEdit, ScenePatchOp, World,
};

use super::ToolError;

pub const MANIFEST: &str = "strata.project.json";
pub const DEFAULT_ACTIONS: [&str; 5] = ["jump", "interact", "pause", "ui_accept", "ui_cancel"];
pub const FATE_COLS: [&str; 7] = ["tick", "seq", "action", "pressed", "fate", "by", "detail"];

/// `strata.project.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub strata_project: u32,
    pub name: String,
    pub startup_scene: String,
    pub tick_hz: u32,
    pub actions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<McpConfig>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpConfig {
    #[serde(default)]
    pub allow_dcc: bool,
}

#[derive(Serialize, Deserialize)]
struct Journal {
    initial: SceneDoc,
    revs: Vec<JournalEntry>,
}

#[derive(Serialize, Deserialize)]
struct JournalEntry {
    label: String,
    ops: Vec<ScenePatchOp>,
}

pub struct SceneState {
    pub history: RevisionHistory,
    journal: Journal,
}

pub struct Project {
    pub root: PathBuf,
    pub manifest: Manifest,
    scenes: BTreeMap<String, SceneState>,
    read_only: bool,
}

/// Live world driven by `play_step`.
///
/// The world starts at local revision 0 (the scene head when play began) so
/// its `ReplayTape` can re-instantiate it exactly. Later scene revisions are
/// re-derived as local edits; `revs` maps local revisions to scene revisions.
pub struct PlaySession {
    pub scene: String,
    pub world: World,
    pub engine: QueryEngine,
    pub tape: ReplayTape,
    local: RevisionHistory,
    revs: Vec<u64>,
    /// Edits committed since the last step; admitted on the next tick.
    pub pending: Vec<SceneEdit>,
    pub axes: [f32; 3],
}

impl PlaySession {
    pub fn new(scene: String, history: &RevisionHistory) -> Self {
        let local = RevisionHistory::new((**history.head_doc()).clone())
            .expect("a committed head always validates");
        let world = World::from_history(&local);
        let mut engine = QueryEngine::new(600);
        engine.observe(&world);
        let tape = ReplayTape::start(&world, 60);
        Self {
            scene,
            world,
            engine,
            tape,
            local,
            revs: vec![history.head().0],
            pending: Vec::new(),
            axes: [0.0; 3],
        }
    }

    /// Scene revision of a local world revision.
    pub fn scene_rev(&self, local: u64) -> u64 {
        self.revs.get(local as usize).copied().unwrap_or(local)
    }

    /// Queues a committed scene revision for the next tick.
    fn admit(&mut self, label: &str, doc: &SceneDoc, scene_rev: u64) -> bool {
        let ops = diff_docs(self.local.head_doc(), doc);
        match self.local.apply(self.local.head(), label, &ops) {
            Ok(out) if **self.local.head_doc() == *doc => {
                self.pending.push(out.edit);
                self.revs.push(scene_rev);
                true
            }
            _ => false,
        }
    }
}

pub struct Session {
    root: PathBuf,
    project: Option<Project>,
    /// Bit mask of enabled optional toolsets.
    pub enabled: u16,
    pub allow_dcc: bool,
    pub read_only: bool,
    pub(super) jobs: BTreeMap<String, super::assets::JobRecord>,
    pub play: Option<PlaySession>,
    /// Fate rows of the most recent `critic_play` run.
    pub critic_fates: Vec<Value>,
}

/// `[a-z0-9_-]{1,64}`: safe as a file stem.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

pub fn fail(error: &str, code: Option<DiagCode>, hint: &str) -> ToolError {
    let mut v = json!({ "error": error, "hint": hint });
    if let Some(code) = code {
        v["code"] = json!(code.id());
    }
    ToolError(v)
}

fn io_fail(path: &Path, e: impl std::fmt::Display) -> ToolError {
    fail(
        "io_error",
        None,
        &format!(
            "{}: {e}",
            path.file_name().unwrap_or_default().to_string_lossy()
        ),
    )
}

pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path, rel: &str) -> Result<T, ToolError> {
    let bytes = fs::read(path).map_err(|e| io_fail(path, e))?;
    strata_spec::decode_diagnostic(rel, &bytes).map_err(|d| {
        let mut e = fail(
            "decode_failed",
            Some(DiagCode::SCENE_DECODE_FAILED),
            "Fix the file at the reported pointer.",
        );
        e.0["detail"] = json!(d.to_string());
        e
    })
}

fn write_if_changed(path: &Path, text: &str) -> Result<(), ToolError> {
    if fs::read_to_string(path).ok().as_deref() != Some(text) {
        fs::write(path, text).map_err(|e| io_fail(path, e))?;
    }
    Ok(())
}

pub fn pretty<T: Serialize>(v: &T) -> String {
    let mut s = serde_json::to_string_pretty(v).unwrap_or_default();
    s.push('\n');
    s
}

/// Joins a relative path below `root`; absolute paths and `..` raise
/// `PROJ_0004`.
pub fn inside(root: &Path, rel: &str) -> Result<PathBuf, ToolError> {
    let p = Path::new(rel);
    let mut path = root.to_owned();
    for part in p.components() {
        if matches!(part, Component::Normal(_) | Component::CurDir) {
            path.push(part);
            if !path.is_symlink() {
                continue;
            }
        }
        return Err(fail(
            "path_escapes_project",
            Some(DiagCode::PATH_ESCAPES_PROJECT),
            "Use a relative path inside the project root.",
        ));
    }
    Ok(path)
}

impl Project {
    pub fn open(root: &Path) -> Result<Self, ToolError> {
        let path = root.join(MANIFEST);
        if !path.is_file() {
            return Err(fail(
                "manifest_missing",
                Some(DiagCode::MANIFEST_MISSING),
                "Call project_init first.",
            ));
        }
        let manifest: Manifest = read_json(&path, MANIFEST)?;
        if manifest.strata_project != 1 {
            return Err(fail(
                "schema_version_unsupported",
                Some(DiagCode::SCHEMA_VERSION_UNSUPPORTED),
                "Set strata_project to 1.",
            ));
        }
        if manifest.actions.len() > strata_world::scene::MAX_ACTIONS {
            return Err(fail(
                "action_table_too_large",
                Some(DiagCode::ACTION_TABLE_TOO_LARGE),
                "List at most 64 actions.",
            ));
        }
        Ok(Self {
            root: root.to_owned(),
            manifest,
            scenes: BTreeMap::new(),
            read_only: false,
        })
    }

    fn scene_path(&self, name: &str) -> PathBuf {
        self.root.join("scenes").join(format!("{name}.scene.json"))
    }
    fn behavior_path(&self, name: &str) -> PathBuf {
        self.root
            .join("behaviors")
            .join(format!("{name}.behavior.json"))
    }
    fn journal_path(&self, name: &str) -> PathBuf {
        self.root
            .join(".strata")
            .join("journal")
            .join(format!("{name}.json"))
    }

    pub fn resolve_scene(&self, name: Option<&str>) -> Result<String, ToolError> {
        let name = name.unwrap_or(&self.manifest.startup_scene);
        if !valid_name(name) {
            return Err(fail(
                "invalid_name",
                None,
                "Scene names use [a-z0-9_-], 1..=64 bytes.",
            ));
        }
        Ok(name.to_owned())
    }

    /// Scene file plus linked behavior files (a behavior file wins).
    fn disk_doc(&self, name: &str) -> Result<SceneDoc, ToolError> {
        let path = self.scene_path(name);
        if !path.is_file() {
            return Err(fail(
                "scene_missing",
                Some(DiagCode::SCENE_DECODE_FAILED),
                &format!("scenes/{name}.scene.json does not exist."),
            ));
        }
        let mut doc: SceneDoc = read_json(&path, &format!("scenes/{name}.scene.json"))?;
        let mut names: Vec<String> = doc.behaviors.keys().cloned().collect();
        names.extend(
            doc.entities
                .values()
                .filter_map(|r| r.components.behavior.clone()),
        );
        names.sort();
        names.dedup();
        for b in names.into_iter().filter(|b| valid_name(b)) {
            let bp = self.behavior_path(&b);
            if bp.is_file() {
                let def: BehaviorDef = read_json(&bp, &format!("behaviors/{b}.behavior.json"))?;
                doc.behaviors.insert(b, def);
            }
        }
        Ok(doc)
    }

    /// Loads (or reloads) a scene and folds external file edits into a new
    /// revision.
    pub fn scene(&mut self, name: Option<&str>) -> Result<(String, &mut SceneState), ToolError> {
        let name = self.resolve_scene(name)?;
        let disk = self.disk_doc(&name)?;
        if !self.scenes.contains_key(&name) {
            let state = self.load_state(&name, &disk)?;
            self.scenes.insert(name.clone(), state);
        }
        let head = self.scenes[&name].history.head_doc().clone();
        if *head != disk {
            let ops = diff_docs(&head, &disk);
            let st = self.scenes.get_mut(&name).expect("loaded above");
            let mut trial = st.history.clone();
            let out = trial.apply(trial.head(), "external edit", &ops);
            match out {
                Ok(_) if **trial.head_doc() == disk => {
                    st.history = trial;
                    st.journal.revs.push(JournalEntry {
                        label: "external edit".into(),
                        ops,
                    });
                    if !self.read_only {
                        self.persist(&name)?;
                    }
                }
                _ => {
                    return Err(fail(
                        "external_edit_rejected",
                        Some(DiagCode::SCENE_DECODE_FAILED),
                        "A file edit is invalid or changes name/seed/actions; fix the file or revert it.",
                    ))
                }
            }
        }
        Ok((name.clone(), self.scenes.get_mut(&name).expect("loaded")))
    }

    fn load_state(&self, name: &str, disk: &SceneDoc) -> Result<SceneState, ToolError> {
        let jp = self.journal_path(name);
        let invalid = |errors: Vec<strata_world::SceneError>| {
            let mut e = fail(
                "scene_invalid",
                Some(DiagCode::SCENE_DECODE_FAILED),
                "Fix the scene file; it does not validate.",
            );
            e.0["errors"] = json!(errors.iter().map(|x| &x.detail).collect::<Vec<_>>());
            e
        };
        if jp.is_file() {
            let journal: Journal = read_json(&jp, &format!(".strata/journal/{name}.json"))?;
            let mut history = RevisionHistory::new(journal.initial.clone()).map_err(invalid)?;
            for entry in &journal.revs {
                history
                    .apply(history.head(), &entry.label, &entry.ops)
                    .map_err(|r| invalid(r.errors))?;
            }
            return Ok(SceneState { history, journal });
        }
        let history = RevisionHistory::new(disk.clone()).map_err(invalid)?;
        Ok(SceneState {
            history,
            journal: Journal {
                initial: disk.clone(),
                revs: Vec::new(),
            },
        })
    }

    /// Creates a scene file and its journal. Never overwrites.
    pub fn create_scene(&mut self, doc: SceneDoc) -> Result<(), ToolError> {
        let name = doc.name.clone();
        if self.scene_path(&name).exists() {
            return Ok(());
        }
        let history = RevisionHistory::new(doc.clone()).map_err(|_| {
            fail(
                "scene_invalid",
                Some(DiagCode::SCENE_DECODE_FAILED),
                "Initial scene does not validate.",
            )
        })?;
        self.scenes.insert(
            name.clone(),
            SceneState {
                history,
                journal: Journal {
                    initial: doc,
                    revs: Vec::new(),
                },
            },
        );
        self.persist(&name)
    }

    /// Journals a committed patch and rewrites the scene and behavior files.
    pub fn record(
        &mut self,
        name: &str,
        label: &str,
        ops: Vec<ScenePatchOp>,
    ) -> Result<(), ToolError> {
        let st = self
            .scenes
            .get_mut(name)
            .expect("scene loaded before record");
        st.journal.revs.push(JournalEntry {
            label: label.into(),
            ops,
        });
        self.persist(name)
    }

    fn persist(&self, name: &str) -> Result<(), ToolError> {
        let st = &self.scenes[name];
        let doc = st.history.head_doc();
        for dir in ["scenes", "behaviors", ".strata/journal"] {
            let d = self.root.join(dir);
            fs::create_dir_all(&d).map_err(|e| io_fail(&d, e))?;
        }
        for (b, def) in doc.behaviors.iter().filter(|(b, _)| valid_name(b)) {
            write_if_changed(&self.behavior_path(b), &pretty(def))?;
        }
        // A behavior removed from the scene loses its file, unless another
        // scene still defines it.
        let prev_names: Vec<String> = st
            .history
            .entries()
            .iter()
            .rev()
            .nth(1)
            .map(|e| e.doc.behaviors.keys().cloned().collect())
            .unwrap_or_default();
        for b in prev_names {
            let used_elsewhere = self
                .scenes
                .iter()
                .any(|(n, s)| n != name && s.history.head_doc().behaviors.contains_key(&b));
            if !doc.behaviors.contains_key(&b) && !used_elsewhere && valid_name(&b) {
                let _ = fs::remove_file(self.behavior_path(&b));
            }
        }
        write_if_changed(&self.scene_path(name), &pretty(&**doc))?;
        write_if_changed(&self.journal_path(name), &pretty(&st.journal))
    }
}

impl Session {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            project: None,
            enabled: 0,
            allow_dcc: false,
            read_only: false,
            jobs: BTreeMap::new(),
            play: None,
            critic_fates: Vec::new(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn set_root(&mut self, root: PathBuf) {
        if root != self.root {
            self.root = root;
            self.project = None;
            self.jobs.clear();
            self.play = None;
        }
    }

    pub fn project(&mut self) -> Result<&mut Project, ToolError> {
        if self.project.is_none() {
            self.project = Some(Project::open(&self.root)?);
        }
        let project = self.project.as_mut().expect("opened");
        project.read_only = self.read_only;
        Ok(project)
    }

    pub fn has_manifest(&self) -> bool {
        self.root.join(MANIFEST).is_file()
    }

    /// Commits a patch outcome: journal, files, and the live play queue.
    /// Returns the live tick when a play session will admit the edit.
    pub fn commit(
        &mut self,
        scene: &str,
        label: &str,
        ops: Vec<ScenePatchOp>,
        out: &PatchOutcome,
    ) -> Result<Option<u64>, ToolError> {
        self.project()?.record(scene, label, ops)?;
        Ok(match &mut self.play {
            Some(p) if p.scene == scene => p
                .admit(label, out.edit.doc(), out.rev.0)
                .then(|| p.world.tick()),
            _ => None,
        })
    }
}

/// One fate as a row of [`FATE_COLS`].
pub fn fate_row(world: &World, f: &FateRecord) -> Value {
    let detail = match f.fate {
        InputFate::Unhandled => Value::Null,
        InputFate::ConsumedByUi { layer, .. } => json!({ "layer": layer }),
        InputFate::ConsumedByGameplay { handler_idx, .. } => json!({ "handler": handler_idx }),
        InputFate::RejectedByGuard {
            guard_code,
            margin_mm,
            ..
        } => json!({ "guard": guard_code.name(), "margin": margin_mm, "unit": guard_code.unit() }),
    };
    json!([
        f.tick,
        f.seq,
        world.action_name(f.action).unwrap_or("?"),
        f.pressed,
        f.fate.kind_name(),
        f.fate.entity().and_then(|e| world.key_of(e)),
        detail
    ])
}
