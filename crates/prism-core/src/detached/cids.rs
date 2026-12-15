//! Disposable hash trie over the append-only inbox. Word zero covers complete
//! inbox bytes. Each bucket points to a tree of (hash, offset, left, right)
//! nodes. Publish the new node, then its parent link, then coverage last.
//! Retrying a torn append either finds the same offset or rebuilds the trie.
use super::*;
use std::io::{BufRead, BufReader};

const BUCKETS: u64 = 1024;
const FIRST: u64 = BUCKETS + 1;
const NODE: u64 = 4;

// Stable across Rust releases. Always compare the actual CID on a hit.
fn hash(cid: &str) -> u64 {
    cid.bytes().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    })
}

// None means found, otherwise return the empty link where this key belongs.
// Each branch consumes another hash bit, so unrelated messages in the same
// bucket never require rereading their text. Equal hashes follow the same
// path even after all bits are exhausted.
fn vacant(
    file: &mut fs::File,
    next: u64,
    key: u64,
    mut matches: impl FnMut(u64) -> Result<bool>,
) -> Result<Option<u64>> {
    let mut slot = 1 + key % BUCKETS;
    let mut bits = key / BUCKETS;
    loop {
        let node = read_word(file, slot)?;
        if node == 0 {
            return Ok(Some(slot));
        }
        anyhow::ensure!(node > slot && (FIRST..next).contains(&node));
        if read_word(file, node)? == key && matches(read_word(file, node + 1)?)? {
            return Ok(None);
        }
        slot = node + 2 + (bits & 1);
        bits >>= 1;
    }
}

fn indexed(
    file: &mut fs::File,
    inbox: &mut fs::File,
    len: u64,
    cid: &str,
    reset: bool,
) -> Result<(u64, bool)> {
    let mut size = file.metadata()?.len();
    if reset || size == 0 {
        file.set_len(0)?;
        file.rewind()?;
        let mut buf = Vec::with_capacity((FIRST * WORD) as usize);
        for i in 0..FIRST {
            buf.extend(checked_word(i, 0));
        }
        file.write_all(&buf)?;
        size = FIRST * WORD;
    }
    anyhow::ensure!(size >= FIRST * WORD && (size - FIRST * WORD).is_multiple_of(NODE * WORD));
    let mut next = size / WORD;
    let mut covered = read_word(file, 0)?;
    anyhow::ensure!(covered <= len);
    if covered < len {
        scan(inbox, covered, len, |offset, id| {
            if let Some(id) = id {
                let key = hash(&id);
                let Some(slot) = vacant(file, next, key, |old| Ok(old == offset))? else {
                    return Ok(());
                };
                file.seek(SeekFrom::End(0))?;
                for (i, value) in [key, offset, 0, 0].into_iter().enumerate() {
                    file.write_all(&checked_word(next + i as u64, value))?;
                }
                file.seek(SeekFrom::Start(slot * WORD))?;
                file.write_all(&checked_word(slot, next))?;
                next += NODE;
            }

            Ok(())
        })?;
        covered = len;
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&checked_word(0, covered))?;
    }
    let missing = vacant(file, next, hash(cid), |offset| {
        anyhow::ensure!(offset < covered);
        inbox.seek(SeekFrom::Start(offset))?;
        let mut line = String::new();
        BufReader::with_capacity(256, measured(&mut *inbox)).read_line(&mut line)?;
        let id = inbox_cid(&line).context("missing indexed cid")?;
        Ok(id == cid)
    })?;
    Ok((covered, missing.is_none()))
}

fn scan(
    file: &mut fs::File,
    start: u64,
    len: u64,
    mut visit: impl FnMut(u64, Option<String>) -> Result<()>,
) -> Result<()> {
    file.seek(SeekFrom::Start(start))?;
    let mut reader = BufReader::new(measured(file).take(len - start));
    let mut line = String::new();
    let mut offset = start;
    while offset < len {
        line.clear();
        let n = reader.read_line(&mut line)?;
        anyhow::ensure!(line.ends_with('\n'), "incomplete inbox line");
        visit(offset, inbox_cid(&line))?;
        offset += n as u64;
    }
    Ok(())
}

fn lookup(paths: &Paths, cid: &str, start: Option<u64>) -> Result<(u64, bool)> {
    let mut inbox = match fs::File::open(paths.inbox()) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((0, false)),
        Err(e) => return Err(e.into()),
    };
    let len = inbox.metadata()?.len();
    if start.is_none() {
        let path = paths.dir.join("cids.v1");
        if let Ok(index) = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)
        {
            if index.try_lock().is_ok() {
                let mut index = ScopedLock(index);
                for reset in [false, true] {
                    if let Ok(result) = indexed(&mut index.0, &mut inbox, len, cid, reset) {
                        return Ok(result);
                    }
                }
            }
        }
    }
    // Busy or unwritable cache, or a race with another sender after preparation.
    let mut found = false;
    scan(
        &mut inbox,
        start.filter(|&s| s <= len).unwrap_or(0),
        len,
        |_, id| {
            found |= id.as_deref() == Some(cid);
            Ok(())
        },
    )?;
    Ok((len, found))
}

/// Look up history before admission. The final suffix check and append
/// still belong together under the caller's state lock.
pub struct PendingSend<'a> {
    paths: &'a Paths,
    cid: Option<&'a str>,
    covered: u64,
    found: bool,
    line: Vec<u8>,
}

impl Paths {
    pub fn prepare_send<'a>(
        &'a self,
        text: &str,
        cid: Option<&'a str>,
        opts: &crate::modes::SendOpts,
    ) -> Result<PendingSend<'a>> {
        let (covered, found) = match cid {
            Some(id) => lookup(self, id, None)?,
            None => (0, false),
        };
        let mut line = serde_json::to_value(opts)?;
        line["text"] = text.into();
        if let Some(cid) = cid {
            line["cid"] = cid.into();
        }
        Ok(PendingSend {
            line: serde_json::to_vec(&line)?,
            paths: self,
            cid,
            covered,
            found,
        })
    }
}

impl PendingSend<'_> {
    pub fn append(mut self, choice: Option<(&str, Option<&str>)>) -> Result<()> {
        if let Some(cid) = self.cid {
            if self.found || lookup(self.paths, cid, Some(self.covered))?.1 {
                return Ok(());
            }
        }
        // Only the model choice depends on the admitted holder. The potentially
        // large text and routing fields were encoded before taking state.lock.
        if let Some((model, effort)) = choice {
            let end = self.line.pop();
            anyhow::ensure!(end == Some(b'}'));
            self.line.extend_from_slice(br#","set_model":"#);
            serde_json::to_writer(
                &mut self.line,
                &serde_json::json!({ "model": model, "effort": effort }),
            )?;
            self.line.push(b'}');
        }
        self.line.push(b'\n');
        let mut inbox = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.paths.inbox())?;
        let new = inbox.metadata()?.len() == 0;
        inbox.write_all(&self.line)?;
        // Acknowledged means kept: on disk before the sender hears OK, so a holder (or the
        // machine) that stops a moment later cannot take it with it.
        inbox.sync_data()?;
        #[cfg(unix)]
        if new {
            fs::File::open(&self.paths.dir)?.sync_all()?;
        }
        #[cfg(not(unix))]
        let _ = new;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colliding_cids_do_not_require_reading_a_chain_of_messages() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths {
            dir: dir.path().to_owned(),
        };
        let ids: Vec<_> = (0..)
            .map(|n| n.to_string())
            .filter(|id| hash(id).is_multiple_of(8192))
            .take(40)
            .collect();
        for id in &ids {
            paths.send_as("hello", Some(id)).unwrap();
        }
        BYTES.set(0);
        paths.send_as("retry", Some(&ids[0])).unwrap();
        let bytes = BYTES.get();
        assert_eq!(Tail::new().read(&paths.inbox()).len(), ids.len());
        eprintln!("collision lookup {bytes} bytes");
        assert!(bytes < 4096);
        for id in &ids {
            BYTES.set(0);
            paths.send_as("retry", Some(id)).unwrap();
            assert!(BYTES.get() < 4096);
        }
        assert_eq!(Tail::new().read(&paths.inbox()).len(), ids.len());
    }
}
