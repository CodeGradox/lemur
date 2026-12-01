//! Each thread's links: the Claude artifacts and GitHub pull requests its
//! agent used or posted, or you did, read from the log of its Claude Code
//! conversation on its host (`.claude/projects/<a folder>/<the conversation's
//! ID>.jsonl`), its subagents' logs too; and the links you added by hand.
//! Artifacts and pull requests count in the agent's messages and tool calls
//! and in what you typed. A tool's results never count: they name artifacts
//! nobody is working on as well, as the ones it lists. What's known of a pull
//! request comes from `gh`.

use crate::config::Host;
use crate::gh::{PullRequest, State};
use crate::remote::{Remote, sh_path};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::path::Path;

/// A link, an artifact's found in a log or one you added: what the agent or
/// you called it, if either did, and when it first came up, as the log has
/// it (ISO 8601 in UTC, so its order is the time's); none for one you added.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Artifact {
    pub url: String,
    pub title: Option<String>,
    pub at: String,
}

impl Artifact {
    /// What to call it: its title; else an artifact's id, the end of its
    /// link, and another link without its `https://`.
    pub fn name(&self) -> &str {
        self.title.as_deref().unwrap_or_else(|| match self.is_artifact() {
            true => self.url.rsplit('/').next().unwrap_or(&self.url),
            false => {
                let bare = self.url.split_once("://").map_or(self.url.as_str(), |(_, rest)| rest);
                bare.strip_suffix('/').unwrap_or(bare)
            }
        })
    }

    /// A Claude artifact's link, not another.
    pub fn is_artifact(&self) -> bool {
        is_artifact(&self.url)
    }
}

fn is_artifact(url: &str) -> bool {
    url.contains("claude.ai/artifact/") || url.contains("claude.ai/code/artifact/")
}

/// `url` as reached from here, said on another host: its own `localhost`,
/// where an agent there has its servers, is `host` from here.
pub fn reached(url: &str, host: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else { return url.to_string() };
    for own in ["localhost", "127.0.0.1", "0.0.0.0", "[::1]"] {
        if let Some(after) = rest.strip_prefix(own)
            && (after.is_empty() || after.starts_with([':', '/', '?', '#']))
        {
            return format!("{scheme}://{host}{after}");
        }
    }
    url.to_string()
}

/// A name you gave a link, and when, in seconds since the epoch. Empty, it
/// goes back to what agents call it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Given {
    name: String,
    at: u64,
}

/// A thread's links: the artifacts found, the latest first; those you added,
/// the latest first; its pull requests, the ones still open first; the links
/// taken off the list, which stay off though the logs still have them; and
/// when its logs were last read, in seconds since the epoch.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Place {
    pub links: Vec<Artifact>,
    #[serde(default)]
    pub added: Vec<Artifact>,
    #[serde(default)]
    pub prs: Vec<PullRequest>,
    /// Pull requests agents linked to that `gh` hasn't told of yet.
    #[serde(default)]
    pending: Vec<u64>,
    #[serde(default)]
    removed: Vec<String>,
    /// The names you gave links, by their links: what agents call them
    /// doesn't change these.
    #[serde(default)]
    names: BTreeMap<String, Given>,
    #[serde(default)]
    pub looked: Option<u64>,
}

impl Place {
    /// Adds what the logs say: a link known already keeps its place, and
    /// takes a title if it had none. One you added stays with those.
    pub fn add(&mut self, found: Vec<Artifact>) {
        for artifact in found {
            if self.removed.contains(&artifact.url) || self.added.iter().any(|l| l.url == artifact.url) {
                continue;
            }
            match self.links.iter_mut().find(|l| l.url == artifact.url) {
                Some(known) => {
                    if known.title.is_none() {
                        known.title = artifact.title;
                    }
                    if known.at.is_empty() || (!artifact.at.is_empty() && artifact.at < known.at) {
                        known.at = artifact.at;
                    }
                }
                None => self.links.push(artifact),
            }
        }
        self.links.sort_by(|a, b| b.at.cmp(&a.at));
    }

    /// Adds link `url` you gave, over those you added before, and brings it
    /// back if it was taken off. False if it's listed already: it stays where
    /// it is.
    pub fn add_by_hand(&mut self, url: &str) -> bool {
        self.removed.retain(|r| r != url);
        let listed = self.links.iter().chain(&self.added).any(|l| l.url == url) || self.prs.iter().any(|pr| pr.url == url);
        if !listed {
            self.added.insert(0, Artifact { url: url.to_string(), title: None, at: String::new() });
        }
        !listed
    }

    /// Gives a link a name of yours at `now`; with none, it goes back to
    /// what agents call it.
    pub fn rename(&mut self, url: &str, name: &str, now: u64) {
        let name = name.trim().to_string();
        self.names.insert(url.to_string(), Given { name, at: now });
    }

    /// What to call `artifact`: the name you gave it, else what agents do.
    pub fn name_of<'a>(&'a self, artifact: &'a Artifact) -> &'a str {
        match self.names.get(&artifact.url) {
            Some(given) if !given.name.is_empty() => &given.name,
            _ => artifact.name(),
        }
    }

    /// Takes a link off the list for good.
    pub fn remove(&mut self, url: &str) {
        self.links.retain(|l| l.url != url);
        self.added.retain(|l| l.url != url);
        self.prs.retain(|pr| pr.url != url);
        self.names.remove(url);
        if !self.removed.iter().any(|r| r == url) {
            self.removed.push(url.to_string());
        }
    }

    /// The pull requests to ask `gh` about every time: those still open, and
    /// those linked to that it hasn't told of yet. Not the merged ones, which
    /// stay merged, or the closed: rarely reopened, and asked again once
    /// agents link to one again.
    pub fn wanted(&self) -> Vec<u64> {
        let open = |pr: &&PullRequest| matches!(pr.state, State::Open | State::Draft);
        let known = self.prs.iter().filter(open);
        let mut wanted: Vec<u64> = known.map(|pr| pr.number).collect();
        wanted.extend(&self.pending);
        wanted
    }

    /// The pull requests not to ask `gh` about though agents link to them:
    /// the merged ones, and those taken off the list.
    pub fn finished(&self) -> Vec<u64> {
        let merged = self.prs.iter().filter(|pr| pr.state == State::Merged);
        let removed = self
            .removed
            .iter()
            .filter_map(|url| url.rsplit_once("/pull/")?.1.parse().ok());
        merged.map(|pr| pr.number).chain(removed).collect()
    }

    /// Notes pull requests agents linked to.
    pub fn link_prs(&mut self, numbers: &[u64]) {
        for &number in numbers {
            let end = format!("/pull/{number}");
            let known = self.pending.contains(&number)
                || self.prs.iter().any(|pr| pr.number == number)
                || self.removed.iter().any(|url| url.ends_with(&end));
            if !known {
                self.pending.push(number);
            }
        }
    }

    /// Takes in what `gh` told: `found`, new or as they are now, unless taken
    /// off the list, and `settled`, no longer waiting for it.
    pub fn add_prs(&mut self, found: Vec<PullRequest>, settled: &[u64]) {
        self.pending.retain(|number| !settled.contains(number));
        for pr in found {
            if self.removed.contains(&pr.url) {
                continue;
            }
            match self.prs.iter_mut().find(|known| known.url == pr.url) {
                Some(known) => *known = pr,
                None => self.prs.push(pr),
            }
        }
        let finished = |pr: &PullRequest| matches!(pr.state, State::Merged | State::Closed);
        self.prs
            .sort_by_key(|pr| (finished(pr), std::cmp::Reverse(pr.number)));
    }

    /// How far back to read at `now`: logs written since the last look, with
    /// room for the host's clock differing; every log the first time.
    pub fn minutes(&self, now: u64) -> Option<u64> {
        self.looked.map(|at| now.saturating_sub(at) / 60 + 5)
    }
}

/// Every thread's links, by host and the thread's address in herdr-core,
/// which it never gives another.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Store(BTreeMap<String, Place>);

impl Store {
    /// What's in `path`; nothing if it's missing or unreadable.
    pub fn load(path: &Path) -> Store {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// Saves it, whole or not at all: it holds what was taken off the list.
    /// Another Lemur (the app, and one built here) may have saved since: what
    /// that took off the list stays off, what it added stays, and threads
    /// only it knows stay.
    pub fn save(&mut self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        for (key, theirs) in Store::load(path).0 {
            match self.0.get_mut(&key) {
                Some(mine) => {
                    for url in &theirs.removed {
                        mine.remove(url);
                    }
                    for link in theirs.added {
                        let known = mine.removed.contains(&link.url) || mine.added.iter().any(|l| l.url == link.url);
                        if !known {
                            mine.added.push(link);
                        }
                    }
                    for (url, given) in theirs.names {
                        let newer = mine.names.get(&url).is_none_or(|m| given.at > m.at);
                        if newer && !mine.removed.contains(&url) {
                            mine.names.insert(url, given);
                        }
                    }
                }
                None => {
                    self.0.insert(key, theirs);
                }
            }
        }
        crate::config::write_whole(path, &serde_json::to_string_pretty(self)?)
    }

    pub fn place(&self, host: &str, thread: &str) -> Option<&Place> {
        self.0.get(&key(host, thread))
    }

    pub fn place_mut(&mut self, host: &str, thread: &str) -> &mut Place {
        self.0.entry(key(host, thread)).or_default()
    }

    /// Thread `from` on `host` goes on as `to`, resumed in a terminal of its
    /// own: its links go with it, unless `to` has some. They stay `from`'s
    /// too, as another Lemur's saving would bring them back. True if they
    /// went.
    pub fn carry(&mut self, host: &str, from: &str, to: &str) -> bool {
        let Some(place) = self.0.get(&key(host, from)).cloned() else { return false };
        match self.0.entry(key(host, to)) {
            Entry::Vacant(free) => {
                free.insert(place);
                true
            }
            Entry::Occupied(_) => false,
        }
    }
}

fn key(host: &str, thread: &str) -> String {
    format!("{host}\n{thread}")
}

/// What a look at a thread finds.
#[derive(Debug, Default, PartialEq)]
pub struct Scan {
    /// The artifacts.
    pub artifacts: Vec<Artifact>,
    /// The GitHub repository of its folder's `origin`, as `gh --repo` takes
    /// it.
    pub repo: Option<String>,
    /// The branch checked out, unless it's the repository's default: that
    /// isn't any pull request's.
    pub branch: Option<String>,
    /// The pull requests of `repo` the agent linked to, by number.
    pub prs: Vec<u64>,
}

/// What's in the logs of Claude Code conversation `conversation` on `host`,
/// those written in the last `minutes` if given, and the repository and
/// branch of folder `path`, where its thread runs.
pub fn scan(host: &Host, path: &str, conversation: Option<&str>, minutes: Option<u64>) -> Result<Scan> {
    parse(&Remote::new(host).run_whole(&script(path, conversation, minutes))?)
}

/// Prints the folder's repository and branch; then each artifact's and pull
/// request's link in what the agent of `conversation` wrote, its subagents
/// too, or you typed, as a Markdown link's text and link when it's an
/// artifact's, and the time of each record with one after its links; then
/// `@@end`. Records with none print nothing: a time for each would pass what
/// herdr-core keeps of the output at some 3 GB of logs. Claude Code keeps
/// each part of an agent's message (its text, a tool call) a record of its
/// own, and marks what you typed. Its log is in the folder named for where
/// the conversation started, or the worktree it moved to: any will do, as
/// the name is its ID. Without one, as in a shell, no log is read.
fn script(path: &str, conversation: Option<&str>, minutes: Option<u64>) -> String {
    let recent = minutes.map_or(String::new(), |m| format!("-mmin -{m} "));
    // Only an ID as Claude Code makes them goes in the script.
    let logs = match conversation.filter(|id| crate::actions::is_uuid(id)) {
        Some(id) => format!(
            "d=\"${{CLAUDE_CONFIG_DIR:-$HOME/.claude}}/projects\"\n\
             [ -d \"$d\" ] && find \"$d\"/*/{id}.jsonl \"$d\"/*/{id}/subagents -type f -name '*.jsonl' {recent}\
             -exec grep -hE '\"type\":\"assistant\"|{you}' {{}} + 2>/dev/null | \
             grep -E 'claude\\.ai/|github\\.com/' | \
             grep -oE '(\\[[^]\"\\\\]{{1,120}}\\]\\()?(https://)?claude\\.ai/(code/)?artifact/[A-Za-z0-9-]{{16,}}|https://github\\.com/[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+/pull/[0-9]+|\"timestamp\":\"[^\"]*\"'\n",
            you = "\"origin\":\\{\"kind\":\"human\"\\}",
        ),
        None => String::new(),
    };
    format!(
        "cd {dir} 2>/dev/null && {{\n\
         echo \"@@origin $(git remote get-url origin 2>/dev/null)\"\n\
         echo \"@@branch $(git symbolic-ref --short HEAD 2>/dev/null)\"\n\
         echo \"@@default $(git symbolic-ref --short refs/remotes/origin/HEAD 2>/dev/null)\"\n\
         }}\n\
         {logs}\
         echo @@end\n",
        dir = sh_path(path),
    )
}

/// Reads what `script` prints: no `@@end`, and it didn't get to finish.
fn parse(out: &str) -> Result<Scan> {
    let Some((lines, _)) = out.rsplit_once("@@end") else {
        bail!("couldn't read Claude's logs");
    };
    let mut found: Vec<Artifact> = vec![];
    let (mut branch, mut default) = ("", "");
    let mut repo = None;
    let mut prs = vec![];
    // Those at the end of `found` still waiting for their record's time.
    let mut undated = 0;
    for line in lines.lines() {
        if let Some(remote) = line.strip_prefix("@@origin ") {
            repo = crate::gh::repo_of(remote);
        } else if let Some(name) = line.strip_prefix("@@branch ") {
            branch = name;
        } else if let Some(name) = line.strip_prefix("@@default ") {
            default = name.strip_prefix("origin/").unwrap_or(name);
        } else if let Some(link) = line.strip_prefix("https://github.com/") {
            if let Some((name, number)) = link.split_once("/pull/")
                && let Ok(number) = number.parse::<u64>()
            {
                prs.push((name.to_string(), number));
            }
        } else if let Some(at) = line
            .strip_prefix("\"timestamp\":\"")
            .and_then(|l| l.strip_suffix('"'))
        {
            let from = found.len() - undated;
            for artifact in &mut found[from..] {
                artifact.at = at.to_string();
            }
            undated = 0;
        } else if let Some(i) = line.rfind("claude.ai/") {
            // The last: a link's text may name its address too, and that
            // says nothing the address doesn't.
            let title = line
                .strip_prefix('[')
                .and_then(|l| l.split_once("]("))
                .map(|(text, _)| text.replace(['*', '`'], "").trim().to_string())
                .filter(|text| !text.is_empty() && !text.contains("claude.ai/"));
            found.push(Artifact {
                url: format!("https://{}", &line[i..]),
                title,
                at: String::new(),
            });
            undated += 1;
        }
    }
    // Without a word on the default, by what it usually is.
    let is_default = match default {
        "" => matches!(branch, "main" | "master"),
        default => branch == default,
    };
    let mut numbers: Vec<u64> = prs
        .into_iter()
        .filter(|(name, _)| repo.as_ref().is_some_and(|r| r.eq_ignore_ascii_case(name)))
        .map(|(_, number)| number)
        .collect();
    numbers.sort_unstable();
    numbers.dedup();
    Ok(Scan {
        artifacts: found,
        branch: (!branch.is_empty() && !is_default).then(|| branch.to_string()),
        repo,
        prs: numbers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use std::path::PathBuf;

    const ONE: &str = "1hJWkh1hjNLMZjGxLk1zCD";
    const TWO: &str = "2VWjSVh3UGph6KPNmbpbzY";
    const UUID: &str = "3c294ca3-861d-415e-998a-101075a5e23c";
    /// The conversation of the thread looked at, and another's.
    const CONV: &str = "0fdfabeb-ca80-4916-a103-275bbb5e8614";
    const OTHER: &str = "9b2d6f10-4c1e-4f3a-8e2b-5d7c9a0e1f23";

    fn link(id: &str, at: &str) -> Artifact {
        Artifact {
            url: format!("https://claude.ai/artifact/{id}"),
            title: None,
            at: at.into(),
        }
    }

    /// Where Claude Code keeps the log of conversation `id` in `config`, as
    /// one started in the folder it calls `folder`.
    fn log_of(config: &Path, folder: &str, id: &str) -> PathBuf {
        let dir = config.join("projects").join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(format!("{id}.jsonl"))
    }

    /// Runs the script on logs in `config`, as a host would.
    fn scanned(config: &Path, path: &str, conversation: Option<&str>, minutes: Option<u64>) -> Scan {
        let out = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(script(path, conversation, minutes))
            .env("CLAUDE_CONFIG_DIR", config)
            .output()
            .unwrap();
        parse(&String::from_utf8_lossy(&out.stdout)).unwrap()
    }

    /// The artifacts in the logs of conversation `CONV`.
    fn run(config: &Path, minutes: Option<u64>) -> Vec<Artifact> {
        scanned(config, "/srv/api", Some(CONV), minutes).artifacts
    }

    fn pr(number: u64, state: State) -> PullRequest {
        PullRequest {
            url: format!("https://github.com/o/r/pull/{number}"),
            number,
            title: format!("number {number}"),
            state,
        }
    }

    /// A name you give stays whatever agents call the link later, goes with
    /// it, and with none, what they call it shows again. Two Lemurs keep the
    /// newer of what they gave it.
    #[test]
    fn a_name_you_give_a_link_stays() {
        let url = link(ONE, "").url;
        let mut place = Place::default();
        place.add(vec![Artifact {
            title: Some("Handover".into()),
            ..link(ONE, "1")
        }]);
        let shown = |p: &Place| p.name_of(&p.links[0]).to_string();
        assert_eq!(shown(&place), "Handover");
        place.rename(&url, "  My doc ", 10);
        assert_eq!(shown(&place), "My doc");
        place.add(vec![Artifact {
            title: Some("Another".into()),
            ..link(ONE, "2")
        }]);
        assert_eq!(shown(&place), "My doc", "what agents say doesn't change it");
        place.rename(&url, " ", 11);
        assert_eq!(shown(&place), "Handover");

        let dir = TempDir::new("links-names");
        let file = dir.join("links.json");
        let mut first = Store::default();
        let of = |s: &mut Store| s.place_mut("agent", "t1").rename(&url, "Mine", 20);
        first.place_mut("agent", "t1").add(vec![link(ONE, "1")]);
        of(&mut first);
        first.save(&file).unwrap();
        let mut second = Store::load(&file);
        let place = |s: &Store, url: &str| {
            let place = s.place("agent", "t1").unwrap();
            let link = place.links.iter().find(|l| l.url == url).unwrap().clone();
            place.name_of(&link).to_string()
        };
        assert_eq!(place(&second, &url), "Mine", "kept in the file");

        first.place_mut("agent", "t1").rename(&url, "Newer", 30);
        first.save(&file).unwrap();
        second.save(&file).unwrap();
        assert_eq!(place(&Store::load(&file), &url), "Newer");
        // Put back to what it was, in the same second it was named.
        let mut third = Store::load(&file);
        third.place_mut("agent", "t1").rename(&url, "", 30);
        third.save(&file).unwrap();
        assert_eq!(place(&Store::load(&file), &url), ONE);

        let mut gone = Store::load(&file);
        gone.place_mut("agent", "t1").remove(&url);
        gone.save(&file).unwrap();
        assert!(
            !std::fs::read_to_string(&file)
                .unwrap()
                .contains("\"names\":{\"http")
        );
    }

    /// Two Lemurs keep one file: what either took off the list stays off,
    /// whichever saves last.
    #[test]
    fn what_another_lemur_removed_stays_removed() {
        let dir = TempDir::new("links-two");
        let file = dir.join("links.json");
        let mut first = Store::default();
        let place = first.place_mut("agent", "t1");
        place.add(vec![link(ONE, "1"), link(TWO, "2")]);
        first.save(&file).unwrap();
        let mut second = Store::load(&file);

        first.place_mut("agent", "t1").remove(&link(ONE, "").url);
        first.place_mut("agent", "t2").add(vec![link(TWO, "3")]);
        first.save(&file).unwrap();
        second.save(&file).unwrap();

        let kept = Store::load(&file);
        let api = kept.place("agent", "t1").unwrap();
        assert_eq!(api.links, [link(TWO, "2")]);
        assert!(api.removed.contains(&link(ONE, "").url));
        assert!(kept.place("agent", "t2").is_some(), "its thread stays");
        assert_eq!(
            second.place("agent", "t1").unwrap().links,
            [link(TWO, "2")],
            "the one that saved last shows it too"
        );
    }

    /// A link you add goes over those you added before, once; the logs having
    /// it later don't list it again, and one taken off comes back once added.
    /// What another Lemur added stays, whichever saves last, unless this one
    /// took it off.
    #[test]
    fn links_you_add_list_by_themselves() {
        let grafana = "https://grafana.example.com/d/abc";
        let mut place = Place::default();
        assert!(place.add_by_hand(grafana));
        assert!(place.add_by_hand(&link(ONE, "").url));
        let added = |p: &Place| p.added.iter().map(|l| l.url.clone()).collect::<Vec<_>>();
        assert_eq!(added(&place), [link(ONE, "").url, grafana.to_string()], "the latest first");
        assert!(!place.add_by_hand(grafana), "listed already");
        assert_eq!(added(&place).len(), 2);

        place.add(vec![link(ONE, "1"), link(TWO, "2")]);
        assert_eq!(place.links, [link(TWO, "2")], "one you added stays with those");
        assert!(!place.add_by_hand(&link(TWO, "").url), "found already");

        place.remove(grafana);
        assert_eq!(added(&place), [link(ONE, "").url]);
        assert!(place.add_by_hand(grafana), "back once added");
        assert_eq!(added(&place), [grafana.to_string(), link(ONE, "").url]);

        let dir = TempDir::new("links-added");
        let file = dir.join("links.json");
        let mut first = Store::default();
        first.place_mut("agent", "t1").add_by_hand("https://a.example.com");
        first.save(&file).unwrap();
        let mut second = Store::load(&file);
        first.place_mut("agent", "t1").add_by_hand("https://b.example.com");
        first.save(&file).unwrap();
        second.place_mut("agent", "t1").remove("https://a.example.com");
        second.save(&file).unwrap();
        let kept = Store::load(&file);
        let urls: Vec<&str> = kept.place("agent", "t1").unwrap().added.iter().map(|l| l.url.as_str()).collect();
        assert_eq!(urls, ["https://b.example.com"], "the other's stays, and the one taken off stays off");
    }

    /// A thread resumed in a terminal of its own keeps its links; one that has
    /// some keeps its own.
    #[test]
    fn a_resumed_thread_keeps_its_links() {
        let mut store = Store::default();
        store.place_mut("agent", "t1").add_by_hand("https://a.example.com");
        store.place_mut("agent", "t3").add_by_hand("https://c.example.com");
        assert!(store.carry("agent", "t1", "t2"));
        assert!(!store.carry("agent", "t1", "t3"));
        assert!(!store.carry("agent", "t9", "t4"));
        let added = |t: &str| store.place("agent", t).map(|p| p.added[0].url.clone());
        assert_eq!(added("t2").as_deref(), Some("https://a.example.com"));
        assert_eq!(added("t3").as_deref(), Some("https://c.example.com"));
        assert!(store.place("agent", "t4").is_none(), "nothing to carry");
    }

    /// Records with no link print nothing, not even their time.
    #[test]
    fn records_without_a_link_print_nothing() {
        let config = TempDir::new("artifact-quiet");
        let record = |text: String, at: &str| {
            format!("{{\"message\":\"{text}\",\"type\":\"assistant\",\"timestamp\":\"{at}\"}}")
        };
        let log = [
            record("nothing here".into(), "T1"),
            record(format!("see https://claude.ai/artifact/{ONE}"), "T2"),
        ]
        .join("\n");
        std::fs::write(log_of(&config, "-srv-api", CONV), log + "\n").unwrap();
        let out = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(script("/srv/api", Some(CONV), None))
            .env("CLAUDE_CONFIG_DIR", &*config)
            .output()
            .unwrap();
        let printed = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(!printed.contains("T1"), "{printed}");
        assert!(printed.contains("T2"), "{printed}");
    }

    /// A Markdown link whose text is its address, or names the site, goes by
    /// its address, and has no title.
    #[test]
    fn a_links_text_can_name_its_address() {
        let out = format!(
            "[https://claude.ai/artifact/{ONE}](https://claude.ai/artifact/{ONE}\n\
             [see claude.ai/artifact docs](https://claude.ai/artifact/{TWO}\n@@end\n"
        );
        let found = parse(&out).unwrap().artifacts;
        assert_eq!(
            found,
            [link(ONE, ""), link(TWO, "")],
            "the addresses, no titles"
        );
    }

    /// As Claude Code writes them: what the thread's agent wrote counts, in
    /// messages and tool calls and by subagents, not what people or tools
    /// did, nor what only looks like a link, nor another conversation's,
    /// though it ran in the same folder. The log is found by the
    /// conversation's ID wherever it is.
    #[test]
    fn links_are_read_from_what_the_threads_agent_wrote() {
        let config = TempDir::new("artifact-logs");
        let record = |kind: &str, content: String, at: &str| {
            format!(
                "{{\"parentUuid\":null,\"message\":{{\"role\":\"x\",\"content\":{content}}},\
                 \"type\":\"{kind}\",\"uuid\":\"u\",\"timestamp\":\"{at}\"}}"
            )
        };
        let log = [
            record(
                "assistant",
                format!(
                    "[{{\"type\":\"text\",\"text\":\"The doc is ready: [**Handover** doc](https://claude.ai/artifact/{ONE}).\\nMore: https://claude.ai/code/artifact/{UUID}#page\"}}]"
                ),
                "2026-11-01T10:00:00.000Z",
            ),
            record(
                "user",
                "[{\"type\":\"tool_result\",\"content\":\"Created from the type https://claude.ai/artifact/QKN21svewxgyPb6SYRqWnd\"}]"
                    .to_string(),
                "2026-11-01T10:30:00.000Z",
            ),
            record(
                "user",
                "\"Look at https://claude.ai/artifact/PastedByAPerson1234567\"".to_string(),
                "2026-11-01T10:40:00.000Z",
            ),
            record(
                "assistant",
                "\"Its links are claude.ai/artifact/{id} and claude.ai/artifact/short\"".to_string(),
                "2026-11-01T10:50:00.000Z",
            ),
        ]
        .join("\n");
        std::fs::write(log_of(&config, "-srv-api", CONV), log + "\n").unwrap();
        let subagents = config.join("projects/-srv-api").join(CONV).join("subagents");
        std::fs::create_dir_all(&subagents).unwrap();
        let tool_call = record(
            "assistant",
            format!(
                "[{{\"type\":\"tool_use\",\"name\":\"Artifact\",\"input\":{{\"action\":\"read\",\"url\":\"https://claude.ai/artifact/{TWO}\"}}}}]"
            ),
            "2026-11-02T08:00:00.000Z",
        );
        std::fs::write(subagents.join("agent.jsonl"), tool_call + "\n").unwrap();
        let theirs = record("assistant", "\"https://claude.ai/artifact/AnotherThreadsArtifact1\"".into(), "2026-11-03T08:00:00.000Z");
        std::fs::write(log_of(&config, "-srv-api", OTHER), theirs + "\n").unwrap();

        let mut place = Place::default();
        place.add(run(&config, None));
        let got: Vec<(&str, Option<&str>, &str)> = place
            .links
            .iter()
            .map(|a| (a.url.as_str(), a.title.as_deref(), a.at.as_str()))
            .collect();
        let (one, two, uuid) = (
            format!("https://claude.ai/artifact/{ONE}"),
            format!("https://claude.ai/artifact/{TWO}"),
            format!("https://claude.ai/code/artifact/{UUID}"),
        );
        assert_eq!(
            got,
            [
                (two.as_str(), None, "2026-11-02T08:00:00.000Z"),
                (
                    one.as_str(),
                    Some("Handover doc"),
                    "2026-11-01T10:00:00.000Z"
                ),
                (uuid.as_str(), None, "2026-11-01T10:00:00.000Z"),
            ]
        );

        let elsewhere = scanned(&config, "/srv/web", Some(CONV), None).artifacts;
        assert_eq!(elsewhere.len(), 3, "by its ID, wherever the thread runs");
        assert_eq!(scanned(&config, "/srv/api", Some(OTHER), None).artifacts.len(), 1, "the other's own");
        assert!(scanned(&config, "/srv/api", None, None).artifacts.is_empty(), "no conversation, no logs");
        let ran = config.join("ran");
        let odd = format!("x; touch {}", ran.display());
        assert!(scanned(&config, "/srv/api", Some(&odd), None).artifacts.is_empty());
        assert!(!ran.exists(), "only an ID goes in the script");
    }

    /// Artifacts and this repository's pull requests count, in what the agent
    /// wrote and what you typed; no other link does, said or typed.
    #[test]
    fn only_artifacts_and_pull_requests_count() {
        let config = TempDir::new("said-links");
        let dir = config.join("api");
        std::fs::create_dir(&dir).unwrap();
        let git = |args: &[&str]| crate::test_support::git_in(&dir, args);
        git(&["init", "-q", "-b", "main"]);
        git(&["remote", "add", "origin", "git@github.com:owner/api.git"]);
        let path = dir.to_string_lossy().into_owned();
        let agent = |content: String, at: &str| {
            format!(
                "{{\"parentUuid\":null,\"message\":{{\"model\":\"m\",\"id\":\"x\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[{content}]}},\
                 \"type\":\"assistant\",\"timestamp\":\"{at}\"}}"
            )
        };
        let user = |content: &str, at: &str, extra: &str| {
            format!("{{\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":{content}}},\"timestamp\":\"{at}\"{extra}}}")
        };
        let log = [
            agent(
                format!(
                    "{{\"type\":\"text\",\"text\":\"See [the **docs**](https://docs.example.com/guide/), `https://localhost:3000/x` or https://example.com/a?b=1&c=2.\\nThe doc: https://claude.ai/artifact/{ONE}.\"}}"
                ),
                "T1",
            ),
            agent(
                format!(
                    "{{\"type\":\"tool_use\",\"name\":\"Bash\",\"input\":{{\"command\":\"curl https://api.example.com/x; open https://claude.ai/artifact/{TWO}\"}}}}"
                ),
                "T2",
            ),
            user(
                "\"Look at https://linear.app/laft/issue/DEV-1, https://github.com/owner/api/pull/7 and https://github.com/zed-industries/zed/pull/1\"",
                "T4",
                ",\"origin\":{\"kind\":\"human\"}",
            ),
        ]
        .join("\n");
        std::fs::write(log_of(&config, "-api", CONV), log + "\n").unwrap();

        let scan = scanned(&config, &path, Some(CONV), None);
        assert_eq!(scan.prs, [7], "this repository's");
        let mut got: Vec<(&str, Option<&str>, &str)> =
            scan.artifacts.iter().map(|a| (a.url.as_str(), a.title.as_deref(), a.at.as_str())).collect();
        got.sort();
        let (one, two) = (format!("https://claude.ai/artifact/{ONE}"), format!("https://claude.ai/artifact/{TWO}"));
        assert_eq!(got, [(one.as_str(), None, "T1"), (two.as_str(), None, "T2")]);
        let named = |url: &str| Artifact { url: url.into(), title: None, at: String::new() }.name().to_string();
        assert_eq!(named("https://docs.example.com/guide/"), "docs.example.com/guide");
        assert_eq!(named(&one), ONE, "an artifact by its id");
    }

    /// A link to another host's own `localhost` goes to that host; any other
    /// is left as it is.
    #[test]
    fn another_hosts_localhost_is_that_host() {
        for (said, there) in [
            ("http://localhost:3000/admin?q=1", "http://agent:3000/admin?q=1"),
            ("http://127.0.0.1:5173", "http://agent:5173"),
            ("http://0.0.0.0:8080/", "http://agent:8080/"),
            ("http://[::1]:3000", "http://agent:3000"),
            ("https://localhost", "https://agent"),
            ("http://localhost.example.com:3000", "http://localhost.example.com:3000"),
            ("https://docs.example.com/localhost", "https://docs.example.com/localhost"),
        ] {
            assert_eq!(reached(said, "agent"), there, "{said}");
        }
    }

    /// After the first look, only logs written since are read: they can be
    /// hundreds of megabytes.
    #[test]
    fn only_logs_written_lately_are_read_again() {
        let config = TempDir::new("artifact-recent");
        let log = log_of(&config, "-srv-api", CONV);
        std::fs::write(
            &log,
            format!(
                "{{\"type\":\"assistant\",\"text\":\"https://claude.ai/artifact/{ONE}\",\"timestamp\":\"t\"}}\n"
            ),
        )
        .unwrap();
        assert_eq!(run(&config, Some(5)).len(), 1, "just written");
        let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::File::options()
            .write(true)
            .open(&log)
            .unwrap()
            .set_modified(long_ago)
            .unwrap();
        assert!(run(&config, Some(5)).is_empty());
        assert_eq!(run(&config, None).len(), 1, "the first look");
    }

    #[test]
    fn a_script_that_didnt_finish_says_so() {
        assert!(parse("").is_err());
        assert_eq!(parse("@@end\n").unwrap(), Scan::default());
    }

    /// A folder's repository and branch come from git, and the pull requests
    /// the agent linked to from the logs, only that repository's: an agent
    /// mentioning another project's isn't working on it.
    #[test]
    fn a_folders_repository_and_pull_requests_are_read() {
        let config = TempDir::new("pr-scan");
        let dir = config.join("my repo");
        std::fs::create_dir(&dir).unwrap();
        let git = |args: &[&str]| crate::test_support::git_in(&dir, args);
        git(&["init", "-q", "-b", "main"]);
        git(&["commit", "-q", "--allow-empty", "-m", "init"]);
        let path = dir.to_string_lossy().into_owned();
        std::fs::write(
            log_of(&config, "-my-repo", CONV),
            "{\"text\":\"See https://github.com/Owner/Api/pull/12/files and [#3](https://github.com/owner/api/pull/3), not https://github.com/zed-industries/zed/pull/38639\",\"type\":\"assistant\",\"timestamp\":\"t\"}\n\
             {\"text\":\"Nor one a person pasted: https://github.com/owner/api/pull/4\",\"type\":\"user\",\"timestamp\":\"t\"}\n\
             {\"text\":\"https://github.com/owner/api/pull/12 again\",\"type\":\"assistant\",\"timestamp\":\"t\"}\n",
        )
        .unwrap();
        let scan = |config: &Path| scanned(config, &path, Some(CONV), None);

        let no_remote = scan(&config);
        assert_eq!(no_remote.repo, None);
        assert_eq!(no_remote.prs, [] as [u64; 0], "no repository to be of");
        assert_eq!(no_remote.branch, None, "main, the usual default");

        git(&["remote", "add", "origin", "git@github.com:owner/api.git"]);
        let on_main = scan(&config);
        assert_eq!(on_main.repo.as_deref(), Some("owner/api"));
        assert_eq!(on_main.prs, [3, 12]);
        assert_eq!(on_main.branch, None);

        git(&["checkout", "-q", "-b", "fix/thing"]);
        let on_branch = scan(&config);
        assert_eq!(on_branch.branch.as_deref(), Some("fix/thing"));

        // A repository whose default isn't main or master says so.
        git(&["update-ref", "refs/remotes/origin/trunk", "HEAD"]);
        git(&[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/trunk",
        ]);
        git(&["checkout", "-q", "-b", "trunk"]);
        assert_eq!(scan(&config).branch, None);
        git(&["checkout", "-q", "main"]);
        let main_here = scan(&config);
        assert_eq!(main_here.branch.as_deref(), Some("main"));

        let gone = scanned(&config, &config.join("gone").to_string_lossy(), None, None);
        assert_eq!(gone, Scan::default());
    }

    /// A place's pull requests: the ones still open first, as `gh` last told;
    /// a merged one isn't asked after again, and one taken off stays off.
    #[test]
    fn a_place_keeps_its_pull_requests_as_told() {
        let mut place = Place::default();
        place.link_prs(&[7, 8, 9]);
        assert_eq!(place.wanted(), [7, 8, 9]);

        place.add_prs(
            vec![
                pr(7, State::Merged),
                pr(8, State::Draft),
                pr(6, State::Open),
            ],
            &[7, 8],
        );
        let numbers = |place: &Place| place.prs.iter().map(|p| p.number).collect::<Vec<_>>();
        assert_eq!(numbers(&place), [8, 6, 7], "the merged one last");
        assert_eq!(place.wanted(), [8, 6, 9], "9 not told of yet; 7 is merged");

        place.add_prs(vec![pr(8, State::Open)], &[8]);
        assert_eq!(place.prs[0].state, State::Open, "as it is now");
        assert_eq!(place.prs.len(), 3);

        place.remove(&pr(8, State::Open).url);
        assert_eq!(numbers(&place), [6, 7]);
        place.add_prs(vec![pr(8, State::Open)], &[8]);
        assert_eq!(numbers(&place), [6, 7], "it stays off");
        place.link_prs(&[8, 6, 10]);
        assert_eq!(place.wanted(), [6, 9, 10], "known or taken off aren't new");
        assert_eq!(place.finished(), [7, 8], "merged, and taken off");
    }

    /// A link taken off stays off; one known keeps its first time, and takes
    /// a title it comes by later.
    #[test]
    fn a_place_keeps_its_links_as_told() {
        let mut place = Place::default();
        place.add(vec![link(ONE, "2026-11-02"), link(TWO, "2026-11-03")]);
        assert_eq!(place.links[0], link(TWO, "2026-11-03"), "the latest first");

        let mut titled = link(ONE, "2026-11-04");
        titled.title = Some("Handover".into());
        place.add(vec![titled]);
        let one = &place.links[1];
        assert_eq!(one.name(), "Handover");
        assert_eq!(one.at, "2026-11-02");

        place.remove(&place.links[1].url.clone());
        assert_eq!(place.links.len(), 1);
        place.add(vec![link(ONE, "2026-11-05")]);
        assert_eq!(place.links.len(), 1, "it stays off");
        assert_eq!(place.links[0].name(), TWO);
    }

    #[test]
    fn links_are_saved_with_what_was_taken_off() {
        let dir = TempDir::new("artifact-store");
        let file = dir.join("more/artifacts.json");
        let mut store = Store::default();
        let place = store.place_mut("agent", "t1");
        place.add(vec![link(ONE, "a"), link(TWO, "b")]);
        place.remove(&format!("https://claude.ai/artifact/{ONE}"));
        place.looked = Some(600);
        store.save(&file).unwrap();

        let mut back = Store::load(&file);
        assert!(back.place("agent", "t2").is_none());
        let place = back.place_mut("agent", "t1");
        assert_eq!(place.links, [link(TWO, "b")]);
        assert_eq!(place.minutes(1200), Some(15));
        assert_eq!(Place::default().minutes(1200), None);
        place.add(vec![link(ONE, "a")]);
        assert_eq!(place.links.len(), 1);

        assert!(
            Store::load(&dir.join("gone.json"))
                .place("a", "b")
                .is_none()
        );

        // What came after the links still reads without them.
        std::fs::write(
            &file,
            format!(
                "{{\"agent\\nt1\":{{\"links\":[{{\"url\":\"https://claude.ai/artifact/{ONE}\",\"title\":null,\"at\":\"a\"}}]}}}}"
            ),
        )
        .unwrap();
        let old = Store::load(&file);
        let place = old.place("agent", "t1").unwrap();
        assert_eq!(place.links.len(), 1);
        assert!(place.prs.is_empty());
        assert!(place.added.is_empty());

        let mut with_prs = Store::default();
        with_prs
            .place_mut("agent", "t1")
            .add_prs(vec![pr(5, State::Draft)], &[]);
        with_prs.save(&file).unwrap();
        let back = Store::load(&file);
        let told = &back.place("agent", "t1").unwrap().prs;
        assert_eq!(*told, [pr(5, State::Draft)]);
    }
}
