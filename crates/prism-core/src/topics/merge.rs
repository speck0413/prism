//! A running chat keeps its index in memory and saves it after each change. Another program can
//! change the same index on disk in between (a window renames the chat or a topic, moves or
//! deletes messages). Saving the copy in memory as it is would put back what that program
//! changed, so the save merges: under the chat's lock, what changed on disk since this copy was
//! last read or written is kept, and this copy's own changes are put on top.

use super::{lock_chats, Index, Topics};
use anyhow::{Context, Result};
use serde_json::{Map, Value};

impl Topics {
    /// Save the index, keeping what another program changed on disk since it was last read or
    /// written here. The merged index is this copy's from then on.
    pub(super) fn save_merged(&mut self) -> Result<()> {
        let path = Index::path(&self.ws, &self.index.chat);
        std::fs::create_dir_all(path.parent().context("no folder")?)?;
        let _held = lock_chats(&self.ws, &[&self.index.chat])?;
        if let Some(disk) = Index::load(&self.ws, &self.index.chat) {
            if disk != self.base && disk != self.index {
                self.index = merged(&self.base, &self.index, &disk);
            }
        }
        self.index.save(&self.ws)?;
        self.base = self.index.clone();
        Ok(())
    }
}

/// `ours` and `theirs` both started from `base`: each one's changes, `ours` where both changed
/// the same field. Topics are matched by id; a topic removed on one side stays removed.
fn merged(base: &Index, ours: &Index, theirs: &Index) -> Index {
    let v = |i: &Index| serde_json::to_value(i).unwrap_or(Value::Null);
    let mut out: Index = match serde_json::from_value(merge(&v(base), &v(ours), &v(theirs))) {
        Ok(i) => i,
        Err(_) => return ours.clone(),
    };
    if out.threads.is_empty() {
        return theirs.clone();
    }
    if out.thread(&out.current.clone()).is_none() {
        out.current = out.threads[0].id.clone();
    }
    out
}

fn merge(base: &Value, ours: &Value, theirs: &Value) -> Value {
    if ours == base || ours == theirs {
        return theirs.clone();
    }
    if theirs == base {
        return ours.clone();
    }
    match (base, ours, theirs) {
        (_, Value::Object(o), Value::Object(t)) => {
            let empty = Map::new();
            let b = base.as_object().unwrap_or(&empty);
            Value::Object(merge_fields(b, o, t))
        }
        (_, Value::Array(o), Value::Array(t)) if by_id(o) && by_id(t) => {
            let empty = Vec::new();
            let b = base.as_array().filter(|b| by_id(b)).unwrap_or(&empty);
            Value::Array(merge_items(b, o, t))
        }
        // Both changed the same value: this copy's.
        _ => ours.clone(),
    }
}

fn merge_fields(
    b: &Map<String, Value>,
    o: &Map<String, Value>,
    t: &Map<String, Value>,
) -> Map<String, Value> {
    let mut out = Map::new();
    for k in t.keys().chain(o.keys().filter(|k| !t.contains_key(*k))) {
        let v = match (b.get(k), o.get(k), t.get(k)) {
            (bv, Some(ov), Some(tv)) => merge(bv.unwrap_or(&Value::Null), ov, tv),
            // Removed on one side: removed, unless the other side changed it.
            (Some(bv), Some(v), None) | (Some(bv), None, Some(v)) if v == bv => continue,
            (_, Some(v), None) | (_, None, Some(v)) => v.clone(),
            (_, None, None) => continue,
        };
        out.insert(k.clone(), v);
    }
    out
}

fn id(v: &Value) -> Option<&str> {
    v.get("id")?.as_str()
}

fn by_id(items: &[Value]) -> bool {
    items.iter().all(|v| id(v).is_some())
}

/// Items in `theirs`' order, then the ones only `ours` added. An item that was in `base` and
/// is gone from either side stays gone (a topic merged or deleted elsewhere is not brought back
/// by this copy's later turn).
fn merge_items(b: &[Value], o: &[Value], t: &[Value]) -> Vec<Value> {
    let find = |list: &[Value], key: &str| list.iter().find(|v| id(v) == Some(key)).cloned();
    let mut out = Vec::new();
    for tv in t {
        let key = id(tv).unwrap_or_default();
        match (find(b, key), find(o, key)) {
            (bv, Some(ov)) => out.push(merge(&bv.unwrap_or(Value::Null), &ov, tv)),
            (Some(_), None) => {}
            (None, None) => out.push(tv.clone()),
        }
    }
    for ov in o {
        let key = id(ov).unwrap_or_default();
        if find(t, key).is_none() && find(b, key).is_none() {
            out.push(ov.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::TopicsConfig;
    use crate::topic_edit::{read_blocks, Block, Editor};
    use crate::workspace::Workspace;

    fn setup() -> (tempfile::TempDir, Workspace, TopicsConfig) {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::at(dir.path().to_path_buf());
        std::fs::create_dir_all(ws.dir()).unwrap();
        let cfg = TopicsConfig {
            enabled: true,
            judge: "off".into(),
            ..TopicsConfig::default()
        };
        (dir, ws, cfg)
    }

    // S1 of the state audit: the holder saved its copy of the index over another program's edit.
    #[test]
    fn an_edit_made_elsewhere_survives_the_running_chats_next_save() {
        let (_d, ws, cfg) = setup();
        let mut t = Topics::open(&ws, &cfg, "claude", None).unwrap();
        t.message("hello there", 1);
        let chat = t.index.chat.clone();
        // Another program (a window) renames the chat and its topic while a turn runs.
        let ed = Editor::new(&ws, &cfg);
        ed.rename_chat(&chat, "Renamed elsewhere").unwrap();
        ed.rename_topic(&chat, "t1", "Topic elsewhere").unwrap();
        // The turn ends here: its save must not put the old names back.
        t.turn_done("sess-1", 42, &["a.rs".into()], "the answer", 2);
        let idx = Index::load(&ws, &chat).unwrap();
        assert_eq!(idx.name, "Renamed elsewhere");
        assert_eq!(idx.threads[0].label, "Topic elsewhere");
        // ... and keeps its own changes.
        assert_eq!(idx.threads[0].session, "sess-1");
        assert_eq!(idx.threads[0].tokens, 42);
        assert_eq!(idx.threads[0].files, ["a.rs"]);
        assert_eq!(t.index, idx);
    }

    #[test]
    fn a_topic_added_elsewhere_stays_and_one_deleted_elsewhere_stays_gone() {
        let (_d, ws, cfg) = setup();
        let mut t = Topics::open(&ws, &cfg, "claude", None).unwrap();
        t.message("first subject", 1);
        let chat = t.index.chat.clone();
        let ed = Editor::new(&ws, &cfg);
        let added = ed.new_topic(&chat, "Added elsewhere").unwrap();
        t.turn_done("s", 1, &[], "answer", 2);
        let idx = Index::load(&ws, &chat).unwrap();
        assert!(idx.thread(&added).is_some(), "{idx:?}");
        ed.delete_topic(&chat, &added).unwrap();
        t.turn_done("s", 2, &[], "answer two", 3);
        let idx = Index::load(&ws, &chat).unwrap();
        assert!(idx.thread(&added).is_none(), "{idx:?}");
        assert_eq!(idx.threads[0].tokens, 2);
    }

    // A record filled again before it is saved (see `seed_from_transcript`): those changes are
    // this copy's own, never taken for an older disk to win over.
    #[test]
    fn changes_made_before_the_first_save_are_kept() {
        let (_d, ws, cfg) = setup();
        let mut t = Topics::open(&ws, &cfg, "claude", None).unwrap();
        t.message("hello", 1);
        let chat = t.index.chat.clone();
        let mut idx = Index::load(&ws, &chat).unwrap();
        idx.threads[0].session = "seeded".into();
        let mut t = Topics::from_index(&ws, &cfg, "claude", idx);
        t.turn_done("seeded", 1, &[], "answer", 2);
        assert_eq!(
            Index::load(&ws, &chat).unwrap().threads[0].session,
            "seeded"
        );
    }

    #[test]
    fn values_merge_by_field_and_topics_by_id() {
        let j = |s: &str| serde_json::from_str::<Value>(s).unwrap();
        let base = j(r#"{"a":1,"b":1,"t":[{"id":"x","n":1,"l":"x"},{"id":"y","n":1}]}"#);
        let ours = j(r#"{"a":2,"b":1,"t":[{"id":"x","n":2,"l":"x"},{"id":"y","n":1},{"id":"z"}]}"#);
        let theirs = j(r#"{"a":1,"b":3,"t":[{"id":"x","n":1,"l":"X"}]}"#);
        assert_eq!(
            merge(&base, &ours, &theirs),
            j(r#"{"a":2,"b":3,"t":[{"id":"x","n":2,"l":"X"},{"id":"z"}]}"#)
        );
    }

    // S2 of the state audit: the turn's write of the topic file took no chat lock, so an edit
    // that held it (read, change, write) could write over the turn.
    #[test]
    fn a_turn_written_during_an_edit_waits_for_it_and_is_kept() {
        let (_d, ws, cfg) = setup();
        let mut t = Topics::open(&ws, &cfg, "claude", None).unwrap();
        t.message("one", 1);
        t.turn_done("s", 1, &[], "answer one", 2);
        t.message("two", 3);
        let chat = t.index.chat.clone();
        let (go, ready) = std::sync::mpsc::channel();
        let editor = {
            let (ws, chat) = (ws.clone(), chat.clone());
            std::thread::spawn(move || {
                // What an `Editor` operation does: lock, read the blocks, change, write.
                let _held = lock_chats(&ws, &[&chat]).unwrap();
                let mut blocks = read_blocks(&ws, &chat, "t1");
                go.send(()).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(400));
                blocks.push(Block::Note("edited".into()));
                let path = crate::topics::topic_file(&ws, &chat, "t1");
                let old = std::fs::read_to_string(&path).unwrap();
                let head = old.split_once(crate::topics::TURN_MARK).unwrap().0;
                let body: String = blocks
                    .iter()
                    .map(|b| match b {
                        Block::Turn { user, answer, .. } => {
                            let mut s = format!("\n## user\n{user}\n");
                            if !answer.is_empty() {
                                s.push_str(&format!("\n## assistant\n{answer}\n"));
                            }
                            s
                        }
                        Block::Note(n) => format!("\n## note\n{n}\n"),
                    })
                    .collect();
                crate::topics::write_whole(
                    &path,
                    format!("{head}{}{body}", crate::topics::TURN_MARK).as_bytes(),
                )
                .unwrap();
            })
        };
        ready.recv().unwrap();
        t.turn_done("s", 2, &[], "answer two", 4);
        editor.join().unwrap();
        let text = std::fs::read_to_string(crate::topics::topic_file(&ws, &chat, "t1")).unwrap();
        assert!(text.contains("edited"), "{text}");
        assert!(
            text.contains("answer two"),
            "the turn was written over:\n{text}"
        );
    }
}
