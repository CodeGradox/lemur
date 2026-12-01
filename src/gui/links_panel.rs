//! The Links panel, on the right as the notes and the changes are: the
//! thread on show's pull requests, those of its worktree's branch and those
//! its agent or you linked to, with what `gh` says of them; the Claude
//! artifacts its agent or you used or posted, the latest first (see
//! `links`); and the links you added, pasted in its field. A click opens
//! one; its × takes it off the list for good, and leaves what it links to
//! alone. A link's pencil gives it a name of your own.

use super::{Key, Lemur, Right, icons};
use crate::config::Host;
use crate::gh::{self, Problem, PullRequest, State};
use crate::links::{self, Artifact, Place, Store};
use rune::{El, Key as K, ScrollSpec, TextEdit, Tx, col, icon, row, text};
use rune_kit::shell::SidebarRow;
use rune_kit::{Kit, TextInput};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// How often a thread's log is read and `gh` asked while the panel shows:
/// an agent's log can be hundreds of megabytes.
const EVERY: Duration = Duration::from_secs(30);

pub struct LinksPanel {
    /// The lists kept, `~/.lemur/thread_links.json`; tests have none.
    file: Option<PathBuf>,
    store: Store,
    /// The thread shown.
    thread: Option<Thread>,
    /// The host and thread being read.
    loading: Option<(String, String)>,
    /// Why the logs couldn't be read.
    error: Option<String>,
    /// `gh`, and why it can't say anything.
    gh: PathBuf,
    gh_problem: Option<Problem>,
    /// When they were last asked for.
    asked: Option<Instant>,
    /// The link being given a name.
    renaming: Option<Renaming>,
    /// The field a link is added with.
    adding: TextEdit,
}

/// The thread whose links show: its host, its address in herdr-core, the folder it runs in,
/// its Claude Code conversation if it has one, and what it's called.
#[derive(Clone)]
pub(super) struct Thread {
    host: Host,
    address: String,
    path: String,
    conversation: Option<String>,
    label: String,
}

/// A link being given a name: its link, and the field for it.
struct Renaming {
    url: String,
    input: TextEdit,
}

fn now() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// What reading a thread's log found: its scan, and what `gh` said of its pull requests.
type Found = anyhow::Result<(links::Scan, Option<gh::Looked>)>;

/// The link in what was typed or pasted in the field: one word, with `https://` before it if
/// it has no scheme (`http://` for this Mac's own `localhost`). None for anything else.
fn typed_link(typed: &str) -> Option<String> {
    let typed = typed.trim();
    if typed.is_empty() || typed.contains(char::is_whitespace) {
        return None;
    }
    match typed.split_once("://") {
        Some((scheme, rest)) => (!scheme.is_empty() && !rest.is_empty()).then(|| typed.to_string()),
        None if typed.starts_with("localhost") || typed.starts_with("127.0.0.1") => Some(format!("http://{typed}")),
        None => typed.contains('.').then(|| format!("https://{typed}")),
    }
}

impl LinksPanel {
    pub fn new(data_dir: Option<&Path>) -> LinksPanel {
        let file = data_dir.map(|d| d.join("thread_links.json"));
        let store = file.as_deref().map(Store::load).unwrap_or_default();
        LinksPanel {
            file,
            store,
            thread: None,
            loading: None,
            error: None,
            // Tests have a stand-in, and never the real one.
            gh: PathBuf::from(if cfg!(test) { "/nonexistent/gh" } else { "gh" }),
            gh_problem: None,
            asked: None,
            renaming: None,
            adding: TextEdit::new(""),
        }
    }

    /// Whether it shows thread `on`, by its host and address; with None,
    /// nothing.
    pub(super) fn is_on(&self, on: Option<(&str, &str)>) -> bool {
        self.thread.as_ref().map(|t| (t.host.name.as_str(), t.address.as_str())) == on
    }

    fn shows(&self, host: &str, address: &str) -> bool {
        self.is_on(Some((host, address)))
    }

    /// Thread `from` on `host` goes on as `to`, resumed in a terminal of its own: its links
    /// go with it.
    pub(super) fn carry(&mut self, host: &str, from: &str, to: &str) {
        if self.store.carry(host, from, to) {
            self.save();
        }
    }

    fn save(&mut self) {
        if let Some(file) = &self.file
            && let Err(e) = self.store.save(file)
        {
            self.error = Some(format!("keeping the links: {e:#}"));
        }
    }

    /// What's known of the thread on show.
    fn shown(&self) -> Option<&Place> {
        let t = self.thread.as_ref()?;
        self.store.place(&t.host.name, &t.address)
    }

    /// The artifacts of the thread on show.
    fn links(&self) -> &[Artifact] {
        self.shown().map_or(&[], |place| &place.links)
    }

    /// The links you added to the thread on show.
    fn added(&self) -> &[Artifact] {
        self.shown().map_or(&[], |place| &place.added)
    }

    /// The pull requests of the thread on show.
    fn prs(&self) -> &[PullRequest] {
        self.shown().map_or(&[], |place| &place.prs)
    }

    /// What to call `artifact`: the name you gave it, else the agent's.
    fn name_of<'a>(&'a self, artifact: &'a Artifact) -> &'a str {
        self.shown().map_or(artifact.name(), |p| p.name_of(artifact))
    }

    #[cfg(test)]
    pub(super) fn listed(&self) -> (bool, Vec<String>) {
        let names = self.links().iter().map(|a| self.name_of(a).to_string()).collect();
        (self.loading.is_some(), names)
    }

    /// What's kept of thread `address` on `host`.
    #[cfg(test)]
    pub(super) fn place_mut(&mut self, host: &str, address: &str) -> &mut Place {
        self.store.place_mut(host, address)
    }

    #[cfg(test)]
    fn listed_added(&self) -> Vec<String> {
        self.added().iter().map(|a| self.name_of(a).to_string()).collect()
    }

    #[cfg(test)]
    fn listed_prs(&self) -> (bool, Vec<(u64, State)>) {
        let prs = self.prs().iter().map(|pr| (pr.number, pr.state)).collect();
        (self.loading.is_some(), prs)
    }
}

impl Lemur {
    /// Points the Links panel at the thread on show.
    pub(super) fn show_links(&mut self) {
        let thread = self.active.clone().and_then(|key| {
            let (path, _) = self.place_of(&key)?;
            let host = self.cfg.host(&key.0)?.clone();
            let conversation = self.conversation_of(&key);
            let label = self.label_of(&key.0, &key.1);
            Some(Thread { host, address: key.1, path, conversation, label })
        });
        match thread {
            Some(thread) => self.links_show(thread),
            None => self.links_clear(),
        }
    }

    /// The Claude Code conversation of thread `key`: the one running in it, else the one
    /// kept to resume it.
    fn conversation_of(&self, key: &Key) -> Option<String> {
        let running = self.session_of(key).and_then(|s| s.claude.as_ref()).map(|run| run.id.clone());
        let kept = || self.cfg.threads.iter().find(|t| t.host == key.0 && t.session == key.1).map(|t| t.claude_session.clone());
        running.or_else(kept)
    }

    /// The panel goes by the thread on show (see `Lemur::follow_shown`).
    pub(super) fn links_follow_shown(&mut self) {
        if self.right() != Some(Right::Links) {
            return;
        }
        let on = self.active.is_none();
        let listed = self.active.clone().filter(|k| self.place_of(k).is_some());
        if on || listed.is_some_and(|(host, address)| !self.panels.links.is_on(Some((&host, &address)))) {
            self.show_links();
        }
    }

    /// Shows `thread`, and reads its log if that's new, or due.
    fn links_show(&mut self, thread: Thread) {
        let p = &mut self.panels.links;
        let same = p.shows(&thread.host.name, &thread.address);
        p.thread = Some(thread);
        if !same {
            p.error = None;
            p.gh_problem = None;
            self.drop_renaming();
        }
        let p = &self.panels.links;
        if !same || p.asked.is_none_or(|at| at.elapsed() >= EVERY) {
            self.refresh_links();
        }
    }

    /// Nothing on show to tell the links of.
    fn links_clear(&mut self) {
        let p = &mut self.panels.links;
        if p.thread.take().is_some() {
            p.error = None;
            p.gh_problem = None;
            self.drop_renaming();
        }
    }

    /// Reads the log of the thread on show, what was written since the last time, and asks
    /// `gh` about its pull requests. Another thread being read is left to ask again when it
    /// shows: it may be taking a while, as with the network down.
    fn refresh_links(&mut self) {
        let p = &mut self.panels.links;
        let Some(t) = p.thread.clone() else { return };
        let asked = (t.host.name.clone(), t.address.clone());
        if p.loading.as_ref() == Some(&asked) {
            return;
        }
        p.loading = Some(asked);
        p.asked = Some(Instant::now());
        let started = now();
        let known = p.store.place(&t.host.name, &t.address);
        let minutes = known.and_then(|place| place.minutes(started));
        let wanted = known.map_or(vec![], Place::wanted);
        let finished = known.map_or(vec![], Place::finished);
        let tool = p.gh.clone();
        self.in_background(
            move || {
                let found = links::scan(&t.host, &t.path, t.conversation.as_deref(), minutes).map(|scan| {
                    let looked = scan.repo.as_deref().map(|repo| {
                        let mut numbers = wanted;
                        for number in &scan.prs {
                            if !numbers.contains(number) && !finished.contains(number) {
                                numbers.push(*number);
                            }
                        }
                        gh::look(&tool, repo, scan.branch.as_deref(), &numbers)
                    });
                    (scan, looked)
                });
                (t.host, t.address, found)
            },
            move |s, (host, address, found)| s.links_found(&host.name, &address, started, found),
        );
    }

    /// What reading thread `address` on `host`, started at `started`, found. It's kept
    /// whichever thread shows by now.
    fn links_found(&mut self, host: &str, address: &str, started: u64, found: Found) {
        let p = &mut self.panels.links;
        if p.loading.as_ref().is_some_and(|(h, a)| h == host && a == address) {
            p.loading = None;
        }
        let shown = p.shows(host, address);
        match found {
            Ok((scan, looked)) => {
                if shown {
                    p.error = None;
                    p.gh_problem = looked.as_ref().and_then(|l| l.problem);
                }
                let place = p.store.place_mut(host, address);
                place.add(scan.artifacts);
                // Noted whatever `gh` says, as these logs aren't read again.
                place.link_prs(&scan.prs);
                if let Some(looked) = looked {
                    place.add_prs(looked.prs, &looked.settled);
                }
                place.looked = Some(started);
                p.save();
            }
            Err(e) if shown => p.error = Some(format!("{e:#}")),
            Err(_) => {}
        }
    }

    /// Takes `url` off the list of the thread on show.
    fn remove_link(&mut self, url: &str) {
        let p = &mut self.panels.links;
        let Some(t) = &p.thread else { return };
        p.store.place_mut(&t.host.name, &t.address).remove(url);
        p.save();
    }

    /// Adds the link typed or pasted in the field to the thread on show, and gives the
    /// keyboard back to it. What isn't a link stays in the field.
    fn add_link(&mut self, tx: &mut Tx) {
        let p = &mut self.panels.links;
        let Some(url) = typed_link(&p.adding.text) else { return };
        let Some(t) = &p.thread else { return };
        p.store.place_mut(&t.host.name, &t.address).add_by_hand(&url);
        p.save();
        p.adding.clear();
        p.adding.focused = false;
        tx.blur();
    }

    /// Asks for a name for the link `url`, in its row. Enter, or the keyboard going
    /// elsewhere, keeps what's typed; Esc doesn't. Once the field is gone, the keyboard goes
    /// back to the thread on show.
    fn start_renaming(&mut self, url: String) {
        // Another's name being given is kept, as the keyboard goes elsewhere.
        self.finish_renaming(true);
        let p = &mut self.panels.links;
        let named = p.links().iter().chain(p.added()).find(|l| l.url == url);
        let name = named.map(|a| p.name_of(a).to_string()).unwrap_or_default();
        // All of it selected, so typing replaces it.
        p.renaming = Some(Renaming { url, input: super::prompt::field(&name) });
    }

    /// Done with the name asked for; with `keep`, it's kept.
    fn finish_renaming(&mut self, keep: bool) {
        let p = &mut self.panels.links;
        let Some(renaming) = p.renaming.take() else { return };
        if keep && let Some(t) = &p.thread {
            p.store.place_mut(&t.host.name, &t.address).rename(&renaming.url, &renaming.input.text, now());
            p.save();
        }
    }

    /// The panel goes elsewhere: a name being given is let go.
    fn drop_renaming(&mut self) {
        self.panels.links.renaming = None;
    }

    /// The name being given, or the link being added, has the keyboard.
    pub(super) fn links_editing(&self) -> bool {
        let p = &self.panels.links;
        self.right() == Some(Right::Links) && (p.renaming.as_ref().is_some_and(|r| r.input.focused) || p.adding.focused)
    }

    /// Before each frame: the name being given lost the keyboard, to a click elsewhere or
    /// the panel hidden, and what's typed is kept, as with Enter; and the field to add a link
    /// with, hidden, lets go of the keyboard, so it doesn't take it back as it shows again.
    /// True if that changed anything.
    pub(super) fn links_keyboard(&mut self) -> bool {
        let shown = self.right() == Some(Right::Links);
        let p = &mut self.panels.links;
        let let_go = !shown && std::mem::take(&mut p.adding.focused);
        let naming = shown && p.renaming.as_ref().is_some_and(|r| r.input.focused);
        if p.renaming.is_none() || naming {
            return let_go;
        }
        self.finish_renaming(true);
        true
    }
}

/// A section's name, over its rows: keyed, so it moves with them rather than fading out and
/// in as a row above it goes.
fn section(key: &str, name: &'static str, k: &Kit) -> El {
    text(name).key(key).font(k.ty.small).color(k.c.text_muted).px(4.0).pt(8.0).pb(2.0)
}

/// What a row's keys end with: its link's, so a row keeps its keys as others go, and only
/// the rows below one taken off move, up into its place. Hashed, as a link's `/`s would part
/// a key path.
pub(super) fn link_id(url: &str) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    url.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// A small button on a row, shown under the pointer.
fn row_button(glyph: &'static rune::Icon, tip: &str, key: String, k: &Kit, press: impl Fn(&mut Lemur) + 'static) -> El {
    icons::button(glyph, tip)
        .on_press(press)
        .build(k)
        .key(key)
        .group_opacity(0.0, 1.0)
}

/// A pull request's row: its state, number and title.
fn pr_row(pr: &PullRequest, k: &Kit) -> El {
    let c = &k.c;
    let color = match pr.state {
        State::Open => c.success.fg,
        State::Draft => c.text_muted,
        State::Merged => rune::color::hex("#8250df").unwrap_or(c.info.fg),
        State::Closed => c.danger.fg,
    };
    let state = row()
        .h(18.0)
        .px(6.0)
        .center()
        .radius(k.radius.sm)
        .fill(color.alpha(0.15))
        .child(text(pr.state.name()).font(k.ty.small_medium).color(color));
    let (open, remove, id) = (pr.url.clone(), pr.url.clone(), link_id(&pr.url));
    let r = row()
        .key(format!("links-pr-{id}"))
        .w_full()
        .h(28.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(k.radius.md)
        .hover_group()
        .cursor(rune::Cursor::Pointer)
        .help(pr.url.clone())
        .child(state)
        .child(text(format!("#{}", pr.number)).font(k.ty.ui).color(c.text_faint))
        .child(text(pr.title.clone()).font(k.ty.ui).color(c.text_muted).truncate().grow(1.0).shrink())
        .child(row_button(&icons::X, "Take it off this list", format!("links-pr-remove-{id}"), k, move |s| s.remove_link(&remove)))
        .on_press_tx(move |_: &mut Lemur, tx: &mut Tx| {
            let _ = tx.open_url(&open);
        });
    k.interactive(r)
}

/// An artifact's row, or a link's you added: its name, a pencil to give it one and its ×;
/// or, being named, a field for the name. Its keys start with `keyed`. On another host, a
/// link to its `localhost` goes to `remote`, the name that reaches it.
fn artifact_row(p: &LinksPanel, keyed: &str, artifact: &Artifact, remote: Option<&str>, k: &Kit) -> El {
    let glyph = if artifact.is_artifact() { &icons::SHAPES } else { &icons::LINK };
    let id = link_id(&artifact.url);
    if let Some(r) = p.renaming.as_ref().filter(|r| r.url == artifact.url) {
        // A field of its own rather than the sidebar row's: that one hands the keyboard to
        // the sidebar when it goes, and here it goes back to the thread on show.
        let field = TextInput::new(&r.input)
            .plain()
            .width(None)
            .on_edit(|s: &mut Lemur| &mut s.panels.links.renaming.as_mut().expect("a name being given").input)
            .on_submit(|s: &mut Lemur, _| s.finish_renaming(true))
            .on_key(|s: &mut Lemur, ev, _| {
                if ev.key == K::Escape {
                    s.finish_renaming(false);
                    return true;
                }
                false
            })
            .build(k)
            .key(format!("{keyed}-name-{id}"));
        return row()
            .key(format!("{keyed}-renaming-{id}"))
            .w_full()
            .h(28.0)
            .px(8.0)
            .gap(6.0)
            .center_y()
            .radius(k.radius.md)
            .fill(k.c.pressed)
            .child(icon(glyph, 16.0).color(k.c.icon_muted))
            .child(field.grow(1.0).shrink());
    }
    let line = SidebarRow::new(p.name_of(artifact)).icon(glyph);
    let open = remote.map_or_else(|| artifact.url.clone(), |host| links::reached(&artifact.url, host));
    let (rename, remove, tip) = (artifact.url.clone(), artifact.url.clone(), open.clone());
    let buttons = row()
        .gap(2.0)
        .center_y()
        .child(row_button(&icons::PENCIL, "Give it a name of your own", format!("{keyed}-rename-{id}"), k, move |s| {
            s.start_renaming(rename.clone())
        }))
        .child(row_button(&icons::X, "Take it off this list", format!("{keyed}-remove-{id}"), k, move |s| s.remove_link(&remove)));
    line.trailing(buttons)
        .on_select(move |_: &mut Lemur, tx: &mut Tx| {
            let _ = tx.open_url(&open);
        })
        .build(k)
        .key(format!("{keyed}-{id}"))
        .help(tip)
}

/// The field to add a link to the thread on show with: Enter adds what's pasted, and Esc
/// lets it go. Either way the keyboard goes back to the thread.
fn add_field(p: &LinksPanel, k: &Kit) -> El {
    let field = TextInput::new(&p.adding)
        .placeholder("Paste a link to add it")
        .leading_icon(&icons::PLUS)
        .width(None)
        .on_edit(|s: &mut Lemur| &mut s.panels.links.adding)
        .on_submit(|s: &mut Lemur, tx| s.add_link(tx))
        .on_key(|s: &mut Lemur, ev, tx| {
            if ev.key == K::Escape {
                let adding = &mut s.panels.links.adding;
                adding.clear();
                adding.focused = false;
                tx.blur();
                return true;
            }
            false
        });
    row().w_full().px(12.0).pb(8.0).child(field.build(k).key("links-add"))
}

pub fn view(s: &Lemur, k: &Kit) -> El {
    let p = &s.panels.links;
    let c = &k.c;
    let (links, added, prs) = (p.links(), p.added(), p.prs());
    let count = links.len() + added.len() + prs.len();
    let empty = match (&p.thread, &p.error) {
        (None, _) => Some("Open a thread to see its links.".to_string()),
        (_, Some(e)) => Some(e.clone()),
        _ if count == 0 && p.loading.is_some() => Some("Looking for links…".into()),
        _ if count == 0 => Some(
            "No links here yet. The pull requests of this thread's branch, and the artifacts and pull requests its agent or you use or post, show up here, and the links you add."
                .into(),
        ),
        _ => None,
    };
    // Why there may be pull requests missing.
    let gh_note = p.gh_problem.map(|problem| match problem {
        Problem::Missing => "Install GitHub's gh to see pull requests here.",
        Problem::SignedOut => "Run gh auth login to see pull requests here.",
    });
    let mut list = col().key("links-list").w_full().grow(1.0).min_h(0.0).px(8.0).pb(8.0).gap(1.0).scroll(ScrollSpec { stick_bottom: false });
    if !prs.is_empty() {
        list = list.child(section("links-prs-head", "Pull requests", k));
    }
    list = list.children(prs.iter().map(|pr| pr_row(pr, k)));
    if let Some(note) = gh_note {
        list = list.child(text(note).key("links-gh-note").font(k.ty.small).color(c.text_muted).wrap().padding(4.0));
    }
    let thread = p.thread.as_ref();
    let remote = thread.filter(|t| t.host.ssh != "local").map(|t| super::chrome::reach(s, &t.host));
    for (name, keyed, listed) in [("Artifacts", "links-artifact", links), ("Links", "links-added", added)] {
        if !listed.is_empty() {
            list = list.child(section(&format!("{keyed}-head"), name, k));
        }
        list = list.children(listed.iter().map(|a| artifact_row(p, keyed, a, remote.as_deref(), k)));
    }
    if let Some(e) = empty {
        list = list.child(text(e).key("links-empty").font(k.ty.ui).color(c.text_muted).wrap().padding(4.0));
    }
    let header = super::panels::header("links-head", None, "Links", thread.map(|t| t.label.as_str()), count, k);
    col().key("links-panel").w_full().h_full().min_h(0.0).child(header).children(thread.map(|_| add_field(p, k))).child(list)
}

#[cfg(test)]
#[path = "links_panel_tests.rs"]
pub(super) mod tests;
