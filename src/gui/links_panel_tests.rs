//! The Links panel, driven through Rune's `Runtime` as `tests.rs` drives the window,
//! against a herdr-core of the test's own, whose host's Claude Code logs the tests write.
//! The Linear panel's tests use these helpers too.

use super::super::core::wait_for;
use super::super::{Lemur, Right, on_key, poll, view};
use super::{LinksPanel, Thread};
use crate::config::{Base, ClaudeThread, Config};
use crate::gh::State;
use crate::test_support::{HcServer, TempDir, fake_gh, git_in};
use rune::{Env, Key as K, KeyEvent, Mods, Runtime};
use std::path::{Path, PathBuf};
use crate::gui::tests::{key, open, refreshing};

const ONE: &str = "1hJWkh1hjNLMZjGxLk1zCD";
const TWO: &str = "2VWjSVh3UGph6KPNmbpbzY";
/// Two Claude Code conversations, as Claude Code names them.
const CONV: &str = "0fdfabeb-ca80-4916-a103-275bbb5e8614";
const OTHER: &str = "9b2d6f10-4c1e-4f3a-8e2b-5d7c9a0e1f23";

/// The window on `cfg`, its first snapshot not fetched yet.
pub(in crate::gui) fn window(cfg: Config) -> Runtime<Lemur> {
    let env = Env { system_dark: true, scale: 2.0 };
    let mut rt = Runtime::new(Lemur::new(cfg, None, None), view, (1400.0, 900.0), env);
    rt.on_key = Some(on_key);
    rt.poll = Some(poll);
    rt.frame(0.0);
    rt
}

/// The window on `cfg`, once its first snapshot is in.
pub(in crate::gui) fn loaded(cfg: Config) -> Runtime<Lemur> {
    let mut rt = window(cfg);
    rt.state.refresh();
    assert!(wait_for(&mut rt, 10.0, |s| s.loaded), "the first snapshot");
    rt
}

pub(in crate::gui) fn frames(rt: &mut Runtime<Lemur>, n: usize) {
    for _ in 0..n {
        rt.frame(1.0 / 60.0);
    }
}

pub(in crate::gui) fn click(rt: &mut Runtime<Lemur>, key: &str) {
    // What just came in fades in: a press lands once it shows.
    frames(rt, 20);
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no element keyed {key}"));
    rt.pointer_move(x, y);
    frames(rt, 2);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    frames(rt, 4);
}

pub(in crate::gui) fn press(rt: &mut Runtime<Lemur>, key: K) {
    rt.key(KeyEvent { key, mods: Mods::default() });
    frames(rt, 2);
}

pub(in crate::gui) fn type_text(rt: &mut Runtime<Lemur>, text: &str) {
    for c in text.chars() {
        let shift = c.is_ascii_uppercase();
        rt.key(KeyEvent { key: K::Text(c.to_string()), mods: Mods { shift, ..Mods::default() } });
    }
    frames(rt, 2);
}

/// A log line of an agent's linking to artifact `id` as `title`, at `at`.
fn line(id: &str, title: &str, at: &str) -> String {
    format!("{{\"message\":{{\"content\":\"[{title}](https://claude.ai/artifact/{id})\"}},\"type\":\"assistant\",\"timestamp\":\"{at}\"}}\n")
}

/// Where Claude Code keeps the log of conversation `id` on the test's host, as one started
/// in folder `path`.
fn log_of(server: &HcServer, path: &str, id: &str) -> PathBuf {
    let folder: String = path.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let logs = server.claude_config().join("projects").join(folder);
    std::fs::create_dir_all(&logs).unwrap();
    logs.join(format!("{id}.jsonl"))
}

fn append(log: &Path, text: &str) {
    std::fs::OpenOptions::new()
        .append(true)
        .open(log)
        .and_then(|mut log| std::io::Write::write_all(&mut log, text.as_bytes()))
        .unwrap();
}

/// The window with the Links panel out, keeping its lists in `dir`.
fn with_links(server: &HcServer, dir: &Path) -> Runtime<Lemur> {
    let mut rt = window(server.config());
    rt.state.panels.links = LinksPanel::new(Some(dir));
    rt.update(|s, _| s.toggle_right(Right::Links));
    rt
}

/// Shows thread `address` of the test's host in the panel, running in folder `path` with
/// Claude Code conversation `conversation`, if any.
fn show(rt: &mut Runtime<Lemur>, server: &HcServer, address: &str, path: &str, conversation: Option<&str>) {
    let host = server.config().hosts.remove(0);
    let thread = Thread {
        host,
        address: address.into(),
        path: path.into(),
        conversation: conversation.map(String::from),
        label: address.into(),
    };
    rt.update(|s, _| s.links_show(thread));
}

/// Waits for the panel to have read its thread's log, and to list `names`.
fn lists(rt: &mut Runtime<Lemur>, names: &[&str]) -> bool {
    wait_for(rt, 10.0, |s| {
        let (loading, got) = s.panels.links.listed();
        !loading && got == names
    })
}

fn repo_at(path: &Path) -> String {
    std::fs::create_dir(path).unwrap();
    git_in(path, &["init", "-q", "-b", "main"]);
    git_in(path, &["commit", "-q", "--allow-empty", "-m", "init"]);
    path.to_string_lossy().into_owned()
}

/// The key the row of link `url` has, or a button of its, after `prefix`.
fn keyed(prefix: &str, url: &str) -> String {
    format!("{prefix}-{}", super::link_id(url))
}

/// Artifact `id`'s link.
fn artifact(id: &str) -> String {
    format!("https://claude.ai/artifact/{id}")
}

/// What shows in the panel, in order.
fn texts(rt: &mut Runtime<Lemur>) -> Vec<String> {
    frames(rt, 20);
    rt.elements().into_iter().filter(|e| !e.exiting).filter_map(|e| e.text).collect()
}

/// An artifact's pencil asks for a name in its row: Esc leaves it as it was, Enter keeps
/// what's typed, and emptied it goes back to what the agent called it.
#[test]
fn an_artifact_can_be_given_a_name() {
    let server = HcServer::new("lkname");
    let dir = TempDir::new("lkname");
    std::fs::write(log_of(&server, "/srv/api", CONV), line(ONE, "Handover", "2026-11-01")).unwrap();
    let mut rt = with_links(&server, &dir);
    show(&mut rt, &server, "t1", "/srv/api", Some(CONV));
    assert!(lists(&mut rt, &["Handover"]), "{:?}", rt.state.panels.links.listed());

    let (rename, renaming) = (keyed("links-artifact-rename", &artifact(ONE)), keyed("links-artifact-renaming", &artifact(ONE)));
    click(&mut rt, &rename);
    assert!(rt.find(&renaming).is_some(), "it asks");
    type_text(&mut rt, "Not this");
    press(&mut rt, K::Escape);
    assert!(rt.find(&renaming).is_none());
    assert!(lists(&mut rt, &["Handover"]));

    // What's typed takes the place of what was there.
    click(&mut rt, &rename);
    type_text(&mut rt, "My doc");
    press(&mut rt, K::Enter);
    assert!(lists(&mut rt, &["My doc"]), "{:?}", rt.state.panels.links.listed());
    let kept = std::fs::read_to_string(dir.join("thread_links.json")).unwrap();
    assert!(kept.contains("My doc"), "{kept}");

    // Emptied, it goes back to what the agent called it.
    click(&mut rt, &rename);
    press(&mut rt, K::Backspace);
    press(&mut rt, K::Enter);
    assert!(lists(&mut rt, &["Handover"]), "{:?}", rt.state.panels.links.listed());
}

#[test]
fn another_thread_doesnt_wait_for_the_one_being_read() {
    let server = HcServer::new("lkwait");
    let dir = TempDir::new("lkwait");
    let mut rt = with_links(&server, &dir);
    show(&mut rt, &server, "t1", "/srv/slow", None);
    show(&mut rt, &server, "t2", "/srv/slow", None);
    let reading = rt.state.panels.links.loading.as_ref().map(|(_, address)| address.clone());
    assert_eq!(reading.as_deref(), Some("t2"), "asked at once");
}

/// The artifacts in a thread's own conversation list by themselves, not another's that ran
/// in the same folder, and open with a click. One taken off stays off, the next time Lemur
/// starts too, though the log still has it.
#[test]
fn links_list_by_themselves_and_stay_off_once_removed() {
    let server = HcServer::new("lkpanel");
    let dir = TempDir::new("lkpanel");
    let log = log_of(&server, "/srv/api", CONV);
    std::fs::write(&log, line(ONE, "Handover", "2026-11-01")).unwrap();
    std::fs::write(log_of(&server, "/srv/api", OTHER), line(TWO, "Theirs", "2026-11-01")).unwrap();
    let mut rt = with_links(&server, &dir);
    show(&mut rt, &server, "t1", "/srv/api", Some(CONV));
    assert!(lists(&mut rt, &["Handover"]), "{:?}", rt.state.panels.links.listed());

    // A click on it opens it.
    click(&mut rt, &keyed("links-artifact", &artifact(ONE)));
    assert_eq!(rt.take_url_requests(), [artifact(ONE)]);

    // A new link, in the log since the last look, goes on top.
    append(&log, &line(TWO, "Report", "2026-11-02"));
    rt.update(|s, _| s.refresh_links());
    assert!(lists(&mut rt, &["Report", "Handover"]), "{:?}", rt.state.panels.links.listed());

    // On its ×, it goes, and doesn't open.
    click(&mut rt, &keyed("links-artifact-remove", &artifact(TWO)));
    assert_eq!(rt.state.panels.links.listed().1, ["Handover"]);
    assert!(rt.take_url_requests().is_empty(), "it didn't open");

    // Read from the start again, and by a new Lemur: it stays off.
    rt.update(|s, _| {
        s.panels.links.store.place_mut("local", "t1").looked = None;
        s.refresh_links();
    });
    assert!(lists(&mut rt, &["Handover"]), "{:?}", rt.state.panels.links.listed());
    let mut again = with_links(&server, &dir);
    show(&mut again, &server, "t1", "/srv/api", Some(CONV));
    assert!(lists(&mut again, &["Handover"]), "{:?}", again.state.panels.links.listed());

    // Another thread in the same folder has its own; a shell, none.
    show(&mut rt, &server, "t2", "/srv/api", Some(OTHER));
    assert!(lists(&mut rt, &["Theirs"]), "{:?}", rt.state.panels.links.listed());
    show(&mut rt, &server, "t3", "/srv/api", None);
    assert!(lists(&mut rt, &[]), "{:?}", rt.state.panels.links.listed());
}

/// A link pasted in the field and added with Enter lists under Links, for the thread on show
/// alone, opens with a click, takes a name, and goes for good on its ×. What isn't a link
/// stays in the field. Other links an agent or you write don't list.
#[test]
fn links_you_add_list_under_links() {
    let server = HcServer::new("lkadd");
    let dir = TempDir::new("lkadd");
    let said = "{\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"Dashboard: [Grafana](https://grafana.example.com/d/said)\"}]},\"type\":\"assistant\",\"timestamp\":\"2026-11-03\"}\n";
    std::fs::write(log_of(&server, "/srv/api", CONV), line(ONE, "Handover", "2026-11-01") + said).unwrap();
    let mut rt = with_links(&server, &dir);
    show(&mut rt, &server, "t1", "/srv/api", Some(CONV));
    assert!(lists(&mut rt, &["Handover"]), "not the link said: {:?}", rt.state.panels.links.listed());

    click(&mut rt, "links-add");
    type_text(&mut rt, "not a link");
    press(&mut rt, K::Enter);
    assert!(rt.state.panels.links.listed_added().is_empty());
    assert_eq!(rt.state.panels.links.adding.text, "not a link", "it stays");
    rt.update(|s, _| s.panels.links.adding.clear());

    type_text(&mut rt, "grafana.example.com/d/abc");
    press(&mut rt, K::Enter);
    assert_eq!(rt.state.panels.links.listed_added(), ["grafana.example.com/d/abc"]);
    assert_eq!(rt.state.panels.links.adding.text, "", "the field empties");
    assert!(!rt.state.links_editing(), "and lets go of the keyboard");
    let shown = texts(&mut rt);
    assert!(shown.windows(4).any(|w| w == ["Artifacts", "Handover", "Links", "grafana.example.com/d/abc"]), "{shown:?}");

    let grafana = "https://grafana.example.com/d/abc";
    click(&mut rt, &keyed("links-added", grafana));
    assert_eq!(rt.take_url_requests(), [grafana]);
    click(&mut rt, &keyed("links-added-rename", grafana));
    type_text(&mut rt, "Dashboard");
    press(&mut rt, K::Enter);
    assert_eq!(rt.state.panels.links.listed_added(), ["Dashboard"]);

    // Kept for the thread: another doesn't list it, and a new Lemur does.
    show(&mut rt, &server, "t2", "/srv/api", None);
    assert!(lists(&mut rt, &[]));
    assert!(rt.state.panels.links.listed_added().is_empty());
    let mut again = with_links(&server, &dir);
    show(&mut again, &server, "t1", "/srv/api", Some(CONV));
    assert!(lists(&mut again, &["Handover"]));
    assert_eq!(again.state.panels.links.listed_added(), ["Dashboard"]);

    click(&mut again, &keyed("links-added-remove", grafana));
    assert!(again.state.panels.links.listed_added().is_empty());
    assert!(again.take_url_requests().is_empty(), "it didn't open");
}

/// What's typed is a link with `https://` before it if it has none, and with `http://` for
/// this Mac's own `localhost`; anything with a space, or without a dot, isn't one.
#[test]
fn whats_typed_is_a_link_or_not() {
    for (typed, link) in [
        ("https://grafana.example.com/d/abc", Some("https://grafana.example.com/d/abc")),
        ("  example.com/a?b=1 ", Some("https://example.com/a?b=1")),
        ("localhost:3000/admin", Some("http://localhost:3000/admin")),
        ("127.0.0.1:5173", Some("http://127.0.0.1:5173")),
        ("zed://file/x", Some("zed://file/x")),
        ("not a link", None),
        ("word", None),
        ("https://", None),
        ("", None),
    ] {
        assert_eq!(super::typed_link(typed).as_deref(), link, "{typed}");
    }
}

/// A link to another host's own `localhost` opens that host's: as the status bar's servers
/// do, by its name from here.
#[test]
fn another_hosts_localhost_opens_there() {
    let server = HcServer::new("lkthere");
    let dir = TempDir::new("lkthere");
    let mut rt = with_links(&server, &dir);
    let mut host = server.config().hosts.remove(0);
    (host.name, host.ssh) = ("agent".into(), "agent".into());
    // As added already: the test reads no other host's logs.
    let p = &mut rt.state.panels.links;
    let place = p.store.place_mut("agent", "t1");
    place.add_by_hand("https://grafana.example.com/d/abc");
    place.add_by_hand("http://localhost:3000/admin");
    p.thread = Some(Thread { host, address: "t1".into(), path: "/srv/api".into(), conversation: None, label: "api".into() });
    frames(&mut rt, 20);
    click(&mut rt, &keyed("links-added", "http://localhost:3000/admin"));
    assert_eq!(rt.take_url_requests(), ["http://agent:3000/admin"]);
    click(&mut rt, &keyed("links-added", "https://grafana.example.com/d/abc"));
    assert_eq!(rt.take_url_requests(), ["https://grafana.example.com/d/abc"]);
}

/// A thread's pull requests list with what `gh` says of them, and change as it does: those
/// of its worktree's branch, and those its agent linked to, of its repository only. A click
/// opens one, and × takes it off for good. A merged one isn't asked after again. Without
/// `gh`, or signed out, the panel says so, and links the agent posted meanwhile aren't lost.
#[test]
fn pull_requests_list_with_what_gh_says() {
    let server = HcServer::new("lkprs");
    let dir = TempDir::new("lkprs");
    let repo = dir.join("api");
    let path = repo_at(&repo);
    git_in(&repo, &["remote", "add", "origin", "git@github.com:owner/api.git"]);
    git_in(&repo, &["checkout", "-q", "-b", "fix/thing"]);
    let log = log_of(&server, &path, CONV);
    std::fs::write(
        &log,
        "{\"text\":\"https://github.com/owner/api/pull/40 and https://github.com/zed-industries/zed/pull/38639\",\"type\":\"assistant\",\"timestamp\":\"t\"}\n",
    )
    .unwrap();
    let told = |number: u64, state: &str, draft: bool, title: &str| {
        format!(
            "{{\"isDraft\":{draft},\"number\":{number},\"state\":\"{state}\",\"title\":\"{title}\",\"url\":\"https://github.com/owner/api/pull/{number}\"}}"
        )
    };
    // What it says is in files, so it can change.
    let branch_says = dir.join("branch.json");
    std::fs::write(&branch_says, format!("[{}]", told(41, "OPEN", true, "Fix the thing"))).unwrap();
    let forty_says = dir.join("forty.json");
    std::fs::write(&forty_says, told(40, "MERGED", false, "An earlier fix")).unwrap();
    let gh = fake_gh(
        &dir,
        &format!(
            r#"case "$*" in
  "pr list --repo owner/api --head fix/thing "*) cat '{}' ;;
  "pr view 40 --repo owner/api "*) cat '{}' ;;
  *) echo "asked of: $*" >&2; exit 1 ;;
esac"#,
            branch_says.display(),
            forty_says.display()
        ),
    );

    let mut rt = with_links(&server, &dir);
    rt.state.panels.links.gh = gh;
    let prs = |s: &Lemur| s.panels.links.listed_prs();
    let shows = |rt: &mut Runtime<Lemur>, want: &[(u64, State)]| {
        wait_for(rt, 10.0, |s| {
            let (loading, got) = prs(s);
            !loading && got == want
        })
    };
    show(&mut rt, &server, "t1", &path, Some(CONV));
    assert!(shows(&mut rt, &[(41, State::Draft), (40, State::Merged)]), "the open one first, not another project's: {:?}", prs(&rt.state));
    let fix = "https://github.com/owner/api/pull/41";
    assert!(rt.find(&keyed("links-pr", fix)).is_some());
    assert!(rt.find("links-gh-note").is_none());

    // It's marked ready: so says the panel, and no one asks after 40.
    std::fs::write(&branch_says, format!("[{}]", told(41, "OPEN", false, "Fix the thing"))).unwrap();
    let calls = dir.join("calls");
    std::fs::remove_file(&calls).unwrap();
    rt.update(|s, _| s.refresh_links());
    assert!(shows(&mut rt, &[(41, State::Open), (40, State::Merged)]), "{:?}", prs(&rt.state));
    let asked = std::fs::read_to_string(&calls).unwrap();
    assert!(!asked.contains("pr view 40"), "{asked}");

    click(&mut rt, &keyed("links-pr", fix));
    assert_eq!(rt.take_url_requests(), [fix]);

    // Taken off, it stays off, though it's still the branch's.
    click(&mut rt, &keyed("links-pr-remove", fix));
    assert!(rt.take_url_requests().is_empty(), "it didn't open");
    rt.update(|s, _| s.refresh_links());
    assert!(shows(&mut rt, &[(40, State::Merged)]), "{:?}", prs(&rt.state));

    // Signed out: it says so, and a link posted meanwhile waits for `gh`.
    append(&log, "{\"text\":\"https://github.com/owner/api/pull/42\",\"type\":\"assistant\",\"timestamp\":\"t\"}\n");
    let signed_out = TempDir::new("lkprs-out");
    rt.state.panels.links.gh = fake_gh(&signed_out, "echo 'To get started with GitHub CLI, please run:  gh auth login' >&2; exit 4");
    rt.update(|s, _| s.refresh_links());
    assert!(wait_for(&mut rt, 10.0, |s| s.panels.links.gh_problem.is_some()), "it says so");
    frames(&mut rt, 2);
    assert!(rt.find("links-gh-note").is_some());

    // By now that log is too old to be read again: only the note of it is left.
    let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    std::fs::File::options().write(true).open(&log).unwrap().set_modified(long_ago).unwrap();
    let forty_two = dir.join("forty-two");
    std::fs::write(&forty_two, told(42, "OPEN", false, "Posted meanwhile")).unwrap();
    rt.state.panels.links.gh = fake_gh(&dir, &format!("cat '{}'", forty_two.display()));
    rt.update(|s, _| s.refresh_links());
    assert!(wait_for(&mut rt, 10.0, |s| prs(s).1.iter().any(|(number, _)| *number == 42)), "{:?}", prs(&rt.state));
    frames(&mut rt, 2);
    assert!(rt.find("links-gh-note").is_none(), "it can say now");
}

/// Two Claude threads in one repository, each kept to resume with a conversation of its own
/// whose log has an artifact.
fn two_threads(server: &HcServer, dir: &Path) -> (Config, Vec<String>) {
    let path = repo_at(&dir.join("api"));
    let mut cfg = server.config();
    cfg.bases.push(Base::new("local", &path));
    let mut threads = vec![];
    for (name, conversation, id, title) in [("a", CONV, ONE, "Handover"), ("b", OTHER, TWO, "Report")] {
        let address = server.run(&path, &[&format!("lemur.label={name}")], &["sleep", "600"]);
        cfg.threads.push(ClaudeThread {
            host: "local".into(),
            session: address.clone(),
            path: path.clone(),
            claude_session: conversation.into(),
            label: Some(name.into()),
            issue: None,
            color: None,
        });
        std::fs::write(log_of(server, &path, conversation), line(id, title, "t")).unwrap();
        threads.push(address);
    }
    (cfg, threads)
}

/// **Links** points its panel at the thread on show, and at another's once that shows, in
/// the same folder too.
#[test]
fn the_links_panel_follows_the_thread_on_show() {
    let server = HcServer::new("lkgui");
    let dir = TempDir::new("lkgui");
    let (cfg, threads) = two_threads(&server, &dir);
    let mut rt = loaded(cfg);
    assert!(refreshing(&mut rt, 10.0, |s| threads.iter().all(|t| s.project_of("local", t).is_some())), "listed");
    open(&mut rt, &threads[0]);
    rt.update(|s, _| s.toggle_right(Right::Links));
    assert!(lists(&mut rt, &["Handover"]));
    let shown = texts(&mut rt);
    assert!(shown.iter().any(|t| t == "Links · a"), "named for the thread: {shown:?}");
    assert!(rt.find(&keyed("links-artifact", &artifact(ONE))).is_some());
    open(&mut rt, &threads[1]);
    assert!(lists(&mut rt, &["Report"]));
    rt.update(|s, _| s.toggle_right(Right::Links));
    frames(&mut rt, 30);
    assert!(rt.find(&keyed("links-artifact", &artifact(TWO))).is_none(), "hidden");
}

/// Naming an artifact, or adding a link, ends with the keyboard back on the thread on show:
/// with Enter, Esc, or a click elsewhere, which keeps the name typed as Enter does, as
/// hiding the panel does.
#[test]
fn the_keyboard_comes_back_from_the_panel() {
    let server = HcServer::new("lkkeys");
    let dir = TempDir::new("lkkeys");
    let (cfg, threads) = two_threads(&server, &dir);
    let mut rt = loaded(cfg);
    assert!(refreshing(&mut rt, 10.0, |s| s.project_of("local", &threads[0]).is_some()), "listed");
    open(&mut rt, &threads[0]);
    let shown = key(&threads[0]);
    assert!(wait_for(&mut rt, 10.0, |s| s.terminals.get(&shown).is_some_and(|v| v.painted)), "painted");
    rt.update(|s, _| s.toggle_right(Right::Links));
    assert!(lists(&mut rt, &["Handover"]));
    let rename = keyed("links-artifact-rename", &artifact(ONE));
    // What's typed now shows in the terminal, which echoes it.
    let reaches = |rt: &mut Runtime<Lemur>, word: &str| {
        assert!(rt.state.keyboard_on_terminal(), "the terminal has it, before {word}");
        type_text(rt, word);
        wait_for(rt, 5.0, |s| super::super::terminal::lines(s, &shown).iter().any(|l| l.contains(word)))
    };

    click(&mut rt, &rename);
    assert!(!rt.state.keyboard_on_terminal(), "the field has it");
    type_text(&mut rt, "Mine");
    press(&mut rt, K::Enter);
    assert!(lists(&mut rt, &["Mine"]));
    assert!(reaches(&mut rt, "first"), "{:?}", super::super::terminal::lines(&rt.state, &shown));

    // A click on the terminal keeps what's typed, and gives it the keyboard.
    click(&mut rt, &rename);
    type_text(&mut rt, "Ours");
    click(&mut rt, "term-area");
    assert!(lists(&mut rt, &["Ours"]), "{:?}", rt.state.panels.links.listed());
    assert!(reaches(&mut rt, "second"), "{:?}", super::super::terminal::lines(&rt.state, &shown));

    // Esc too, leaving the name as it was.
    click(&mut rt, &rename);
    type_text(&mut rt, "Not this");
    press(&mut rt, K::Escape);
    assert_eq!(rt.state.panels.links.listed().1, ["Ours"]);
    assert!(reaches(&mut rt, "third"), "{:?}", super::super::terminal::lines(&rt.state, &shown));

    // A link added with Enter, and one let go with Esc.
    click(&mut rt, "links-add");
    assert!(!rt.state.keyboard_on_terminal(), "the field has it");
    type_text(&mut rt, "example.com");
    press(&mut rt, K::Enter);
    assert_eq!(rt.state.panels.links.listed_added(), ["example.com"]);
    assert!(reaches(&mut rt, "fourth"), "{:?}", super::super::terminal::lines(&rt.state, &shown));
    click(&mut rt, "links-add");
    type_text(&mut rt, "example.org");
    press(&mut rt, K::Escape);
    assert_eq!(rt.state.panels.links.listed_added(), ["example.com"]);
    assert_eq!(rt.state.panels.links.adding.text, "", "let go");
    assert!(reaches(&mut rt, "fifth"), "{:?}", super::super::terminal::lines(&rt.state, &shown));

    // Hiding the panel keeps what's typed, and the field lets go. (Where Rune's focus goes
    // then, the sidebar's toggle, is the window's.)
    click(&mut rt, &rename);
    type_text(&mut rt, "Theirs");
    rt.update(|s, _| s.toggle_right(Right::Links));
    frames(&mut rt, 4);
    assert_eq!(rt.state.panels.links.listed().1, ["Theirs"]);
    assert!(rt.state.keyboard_on_terminal());

    // So does the field to add a link with, and it doesn't take the keyboard back as the
    // panel shows again.
    rt.update(|s, _| s.toggle_right(Right::Links));
    click(&mut rt, "links-add");
    rt.update(|s, _| s.toggle_right(Right::Links));
    frames(&mut rt, 4);
    assert!(rt.state.keyboard_on_terminal());
    rt.update(|s, _| s.toggle_right(Right::Links));
    frames(&mut rt, 4);
    assert!(rt.state.keyboard_on_terminal(), "it didn't take it back");
}

/// A thread just started isn't listed yet when it shows: the panel goes to it once it is,
/// and with nothing left on show, it says so.
#[test]
fn the_links_panel_follows_a_thread_once_its_listed() {
    let server = HcServer::new("lklisted");
    let dir = TempDir::new("lklisted");
    let (api, web) = (repo_at(&dir.join("api")), repo_at(&dir.join("web")));
    let a = server.run(&api, &["lemur.label=a"], &["sleep", "600"]);
    let mut cfg = server.config();
    cfg.bases = vec![Base::new("local", &api), Base::new("local", &web)];
    let mut rt = loaded(cfg);
    assert!(refreshing(&mut rt, 10.0, |s| s.project_of("local", &a).is_some()), "listed");
    open(&mut rt, &a);
    rt.update(|s, _| s.toggle_right(Right::Links));
    assert!(rt.state.panels.links.is_on(Some(("local", &a))));

    let b = server.run(&web, &["lemur.label=b"], &["sleep", "600"]);
    rt.update(|s, _| s.open_fresh("local".into(), b.clone()));
    assert!(refreshing(&mut rt, 10.0, |s| s.panels.links.is_on(Some(("local", &b)))), "once it's listed");

    // Nothing on show.
    let mut snap = rt.state.snap.clone();
    snap.hosts[0].bases.iter_mut().for_each(|b| b.worktrees.iter_mut().for_each(|w| w.sessions.clear()));
    snap.hosts[0].other.clear();
    rt.update(|s, _| s.set_snapshot(snap));
    assert_eq!(rt.state.active, None);
    assert!(rt.state.panels.links.is_on(None), "nothing on show");
    frames(&mut rt, 4);
    assert!(rt.find("links-empty").is_some());
    assert!(rt.find("links-add").is_none(), "nothing to add a link to");
}

/// The texts on show in the list, in order: each with its top, and whether it's going.
fn tops(rt: &Runtime<Lemur>) -> Vec<(String, f32, bool)> {
    rt.elements()
        .into_iter()
        .filter(|e| e.path.contains("links-list/"))
        .filter_map(|e| Some((e.text?, e.rect[1], e.exiting)))
        .collect()
}

/// Clicks the × of the row named `name`, as a hand would.
fn take_off(rt: &mut Runtime<Lemur>, name: &str) {
    frames(rt, 20);
    let shown = rt.elements();
    let row = shown.iter().find(|e| !e.exiting && e.text.as_deref() == Some(name)).unwrap_or_else(|| panic!("no {name}"));
    let middle = row.rect[1] + row.rect[3] * 0.5;
    let x = shown
        .iter()
        .find(|e| !e.exiting && e.label.as_deref() == Some("Take it off this list") && (e.rect[1]..e.rect[1] + e.rect[3]).contains(&middle))
        .unwrap_or_else(|| panic!("no × for {name}"));
    let (x, y) = (x.rect[0] + x.rect[2] * 0.5, x.rect[1] + x.rect[3] * 0.5);
    rt.pointer_move(x, y);
    frames(rt, 2);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
}

/// Taking a row off moves only the rows below it, up into its place. Those above it stay
/// where they are, and every other row and section's name stays on show as it goes: none
/// fades out and back in, or jumps from another section.
#[test]
fn taking_a_link_off_moves_only_whats_below_it() {
    let server = HcServer::new("lkmove");
    let dir = TempDir::new("lkmove");
    std::fs::write(log_of(&server, "/srv/api", CONV), line(ONE, "Handover", "2026-11-01") + &line(TWO, "Report", "2026-11-02")).unwrap();
    let mut rt = with_links(&server, &dir);
    show(&mut rt, &server, "t1", "/srv/api", Some(CONV));
    assert!(lists(&mut rt, &["Report", "Handover"]), "{:?}", rt.state.panels.links.listed());
    rt.update(|s, _| {
        let place = s.panels.links.store.place_mut("local", "t1");
        let url = "https://github.com/owner/api/pull/41".to_string();
        place.prs.push(crate::gh::PullRequest { url, number: 41, title: "Fix the thing".into(), state: State::Open });
        for url in ["https://one.example.com", "https://two.example.com", "https://three.example.com"] {
            place.add_by_hand(url);
        }
    });
    frames(&mut rt, 60);
    let goes = |rt: &mut Runtime<Lemur>, name: &str| {
        let before = tops(rt);
        let at = before.iter().position(|(t, _, _)| t == name).unwrap_or_else(|| panic!("{name} in {before:?}"));
        let step = before[at + 1].1 - before[at].1;
        take_off(rt, name);
        for frame in 0..60 {
            rt.frame(1.0 / 60.0);
            let now = tops(rt);
            for (i, (text, top, _)) in before.iter().enumerate().filter(|(i, _)| *i != at) {
                let on_show: Vec<_> = now.iter().filter(|(t, _, _)| t == text).collect();
                assert!(matches!(on_show[..], [(_, _, false)]), "frame {frame}: {text} stays on show, once: {now:?}");
                let moved = on_show[0].1 - top;
                if i < at {
                    assert!(moved.abs() < 0.01, "frame {frame}: {text}, above {name}, stays put: {now:?}");
                } else if frame == 59 {
                    assert!((moved + step).abs() < 0.01, "{text}, below {name}, takes the place above it: {now:?}");
                }
            }
            assert!(now.iter().all(|(t, _, going)| t != name || *going), "frame {frame}: {name} goes: {now:?}");
        }
    };
    let shown: Vec<String> = tops(&rt).into_iter().map(|(t, _, _)| t).collect();
    assert_eq!(
        shown,
        ["Pull requests", "Open", "#41", "Fix the thing", "Artifacts", "Report", "Handover", "Links", "three.example.com", "two.example.com", "one.example.com"]
    );
    goes(&mut rt, "two.example.com");
    goes(&mut rt, "Report");
    assert_eq!(rt.state.panels.links.listed().1, ["Handover"]);
    assert_eq!(rt.state.panels.links.listed_added(), ["three.example.com", "one.example.com"]);
}
