//! Headless tests of the SSH key pages (WI-165) against the fixture. All keys and passphrases
//! are synthetic. A test checks that no secret stays in the views after a request.

use super::ssh_keys::SshKeysView;
use super::tests::{Env, draw, open, runtime, show, start, wait_for, ws_target};
use super::{Section, SettingsPane, SettingsTarget};
use gpui::{Entity, TestAppContext, VisualTestContext};

const PASS: &str = "test-pass-phrase";
const KEY: &str =
    "-----BEGIN OPENSSH PRIVATE KEY-----\nAAAAtestonly\n-----END OPENSSH PRIVATE KEY-----\n";
const ENCRYPTED_KEY: &str = "-----BEGIN OPENSSH PRIVATE KEY-----\nENCRYPTED AAAAtestonly\n-----END OPENSSH PRIVATE KEY-----\n";

fn page(
    env: &Env,
    target: SettingsTarget,
    section: Section,
    cx: &mut VisualTestContext,
) -> (Entity<SettingsPane>, Entity<SshKeysView>) {
    let pane = open(env, target, cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin().is_some())
    });
    show(&pane, section, cx);
    let page = pane
        .read_with(cx, |p, _| p.test_ssh(section))
        .expect("the page");
    (pane, page)
}

fn names(page: &Entity<SshKeysView>, cx: &mut VisualTestContext) -> Vec<String> {
    page.read_with(cx, |p, _| p.test_names())
}

fn secrets_empty(page: &Entity<SshKeysView>, cx: &mut VisualTestContext) -> bool {
    page.read_with(cx, |p, cx| {
        p.test_secret_texts(cx).iter().all(String::is_empty)
    })
}

fn wait_idle(page: &Entity<SshKeysView>, cx: &mut VisualTestContext) {
    wait_for(cx, "the end of the request", |cx| {
        page.read_with(cx, |p, _| !p.test_busy())
    });
}

#[gpui::test]
async fn the_workspace_page_lists_generates_imports_and_deletes(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.add_ssh_key("workspace", "deploy", true));
    let (_pane, page) = page(&env, ws_target(&env), Section::SshKeys, cx);
    wait_for(cx, "the list", |cx| !names(&page, cx).is_empty());
    assert_eq!(names(&page, cx), ["deploy"]);
    assert!(page.read_with(cx, |p, cx| p.test_all_masked(cx)));

    // Generate with a passphrase, entered twice.
    page.update_in(cx, |p, window, cx| {
        p.test_open(false, window, cx);
        p.test_fill("gen", PASS, PASS, "", window, cx);
        p.test_generate(window, cx);
    });
    // The inputs are empty before the answer comes.
    assert!(secrets_empty(&page, cx));
    wait_idle(&page, cx);
    assert!(env.fixture.last_ssh_passphrase_equals(Some(PASS)));
    assert_eq!(env.fixture.ssh_key_names("workspace"), ["deploy", "gen"]);
    wait_for(cx, "the new key", |cx| names(&page, cx).len() == 2);
    assert!(!page.read_with(cx, |p, _| p.test_form_open()));

    // Generate without a passphrase: none is sent.
    page.update_in(cx, |p, window, cx| {
        p.test_open(false, window, cx);
        p.test_fill("plain", "", "", "", window, cx);
        p.test_generate(window, cx);
    });
    wait_idle(&page, cx);
    assert!(env.fixture.last_ssh_passphrase_equals(None));

    // Import. An encrypted key stays encrypted, and the page shows it.
    page.update_in(cx, |p, window, cx| {
        p.test_open(true, window, cx);
        p.test_fill("imp", "", "", ENCRYPTED_KEY, window, cx);
        p.test_import(window, cx);
    });
    assert!(secrets_empty(&page, cx));
    wait_idle(&page, cx);
    assert!(env.fixture.last_ssh_private_key_equals(ENCRYPTED_KEY));
    wait_for(cx, "the imported key", |cx| {
        names(&page, cx).contains(&"imp".to_owned())
    });

    // Delete needs the second press.
    page.update_in(cx, |p, window, cx| p.test_delete("imp", window, cx));
    wait_idle(&page, cx);
    wait_for(cx, "the removal", |cx| {
        !names(&page, cx).contains(&"imp".to_owned())
    });
    assert_eq!(
        env.fixture.ssh_key_calls(),
        [
            "workspace generate gen",
            "workspace generate plain",
            "workspace import imp",
            "workspace delete imp"
        ]
    );
    env.store.shutdown();
}

#[gpui::test]
async fn two_different_passphrases_send_nothing_and_clear_the_inputs(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let (_pane, page) = page(&env, ws_target(&env), Section::SshKeys, cx);
    page.update_in(cx, |p, window, cx| {
        p.test_open(false, window, cx);
        p.test_fill("gen", PASS, "other-pass-phrase", "", window, cx);
        p.test_generate(window, cx);
    });
    assert!(secrets_empty(&page, cx));
    assert!(page.read_with(cx, |p, _| p.test_error().unwrap().contains("not the same")));
    assert!(env.fixture.ssh_key_calls().is_empty());
    // A bad name stops the request before it starts.
    page.update_in(cx, |p, window, cx| {
        p.test_fill("-bad", PASS, PASS, KEY, window, cx);
        p.test_generate(window, cx);
    });
    assert!(page.read_with(cx, |p, _| p.test_error().is_some()));
    // The failed check kept no secret.
    assert!(secrets_empty(&page, cx));
    // The same for the import form: a bad name and an empty key.
    page.update_in(cx, |p, window, cx| {
        p.test_open(true, window, cx);
        p.test_fill("-bad", "", "", KEY, window, cx);
        p.test_import(window, cx);
    });
    assert!(secrets_empty(&page, cx));
    page.update_in(cx, |p, window, cx| {
        p.test_fill("fine", "", "", "  \n ", window, cx);
        p.test_import(window, cx);
    });
    assert!(secrets_empty(&page, cx));
    assert!(env.fixture.ssh_key_calls().is_empty());
    env.store.shutdown();
}

#[gpui::test]
async fn a_failed_import_clears_the_key_and_shows_no_key_text(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let (_pane, page) = page(&env, ws_target(&env), Section::SshKeys, cx);
    let bad = "-----BEGIN RSA PRIVATE KEY-----\nAAAAtestonly\n";
    page.update_in(cx, |p, window, cx| {
        p.test_open(true, window, cx);
        p.test_fill("imp", "", "", bad, window, cx);
        p.test_import(window, cx);
    });
    wait_idle(&page, cx);
    assert!(secrets_empty(&page, cx));
    let error = page.read_with(cx, |p, _| p.test_error().unwrap().to_owned());
    assert!(error.contains("OpenSSH"), "{error}");
    assert!(!error.contains("AAAAtestonly"));
    assert!(env.fixture.ssh_key_calls().is_empty());
    // A name that exists gives a conflict, and the key is cleared too.
    env.fixture.add_ssh_key("workspace", "dup", false);
    page.update_in(cx, |p, window, cx| {
        p.test_fill("dup", "", "", KEY, window, cx);
        p.test_import(window, cx);
    });
    wait_idle(&page, cx);
    assert!(secrets_empty(&page, cx));
    assert!(page.read_with(cx, |p, _| p.test_error().unwrap().contains("Conflict")));
    env.store.shutdown();
}

#[gpui::test]
async fn the_secrets_do_not_stay_when_the_user_leaves_or_loses_the_right(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let (pane, page) = page(&env, ws_target(&env), Section::SshKeys, cx);
    page.update_in(cx, |p, window, cx| {
        p.test_open(true, window, cx);
        p.test_fill("imp", PASS, PASS, KEY, window, cx);
    });
    assert!(!secrets_empty(&page, cx));
    show(&pane, Section::Members, cx);
    assert!(secrets_empty(&page, cx));
    // Switching the form clears the other form's secret too.
    show(&pane, Section::SshKeys, cx);
    page.update_in(cx, |p, window, cx| {
        p.test_fill("gen", PASS, PASS, KEY, window, cx);
        p.test_open(false, window, cx);
    });
    assert!(secrets_empty(&page, cx));
    // Escape closes the form and clears the inputs.
    page.update_in(cx, |p, window, cx| {
        p.test_fill("gen", PASS, PASS, "", window, cx)
    });
    pane.update_in(cx, |p, window, cx| assert!(p.dismiss(window, cx)));
    assert!(secrets_empty(&page, cx));
    assert!(!page.read_with(cx, |p, _| p.test_form_open()));
    // The loss of the right closes the form.
    page.update_in(cx, |p, window, cx| {
        p.test_open(false, window, cx);
        p.test_fill("gen", PASS, PASS, "", window, cx);
        p.set_can_write(false, window, cx);
    });
    assert!(secrets_empty(&page, cx));
    assert!(!page.read_with(cx, |p, _| p.test_form_open()));
    env.store.shutdown();
}

#[gpui::test]
async fn a_member_without_the_right_reads_and_copies_but_cannot_write(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        f.set_role(Some("viewer"));
        f.add_ssh_key("workspace", "deploy", false);
    });
    let (_pane, page) = page(&env, ws_target(&env), Section::SshKeys, cx);
    wait_for(cx, "the list", |cx| !names(&page, cx).is_empty());
    // The write calls do nothing.
    page.update_in(cx, |p, window, cx| {
        p.test_open(false, window, cx);
        p.test_fill("gen", "", "", "", window, cx);
        p.test_generate(window, cx);
        p.test_delete("deploy", window, cx);
    });
    assert!(env.fixture.ssh_key_calls().is_empty());
    assert_eq!(names(&page, cx), ["deploy"]);
    // Copy gives the public key (one line), never a private key.
    page.update(cx, |p, cx| p.test_copy("deploy", cx));
    let copied = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
    assert_eq!(copied, "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIfixturedeploy");
    assert!(!copied.contains("PRIVATE"));
    draw(cx);
    env.store.shutdown();
}

#[gpui::test]
async fn the_instance_page_is_for_admins_and_the_account_page_for_everyone(
    cx: &mut TestAppContext,
) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| {
        f.set_admin(true);
        f.add_ssh_key("global", "ci", false);
        f.add_ssh_key("user", "mine", true);
    });
    let (pane, global) = page(&env, ws_target(&env), Section::GlobalSshKeys, cx);
    wait_for(cx, "the instance list", |cx| names(&global, cx) == ["ci"]);
    global.update_in(cx, |p, window, cx| {
        p.test_open(false, window, cx);
        p.test_fill("g2", PASS, PASS, "", window, cx);
        p.test_generate(window, cx);
    });
    wait_idle(&global, cx);
    assert_eq!(env.fixture.ssh_key_names("global"), ["ci", "g2"]);

    show(&pane, Section::AccountSshKeys, cx);
    let account = pane
        .read_with(cx, |p, _| p.test_ssh(Section::AccountSshKeys))
        .unwrap();
    wait_for(cx, "the account list", |cx| names(&account, cx) == ["mine"]);
    account.update_in(cx, |p, window, cx| {
        p.test_open(true, window, cx);
        p.test_fill("mine2", "", "", KEY, window, cx);
        p.test_import(window, cx);
    });
    wait_idle(&account, cx);
    assert_eq!(env.fixture.ssh_key_names("user"), ["mine", "mine2"]);
    assert!(
        env.fixture
            .ssh_key_calls()
            .contains(&"user import mine2".to_owned())
    );
    env.store.shutdown();
}

#[gpui::test]
async fn a_user_who_is_not_an_admin_has_no_instance_page(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |_| {});
    let pane = open(&env, ws_target(&env), cx);
    wait_for(cx, "me", |cx| {
        pane.read_with(cx, |p, _| p.test_admin() == Some(false))
    });
    show(&pane, Section::GlobalSshKeys, cx);
    assert!(
        pane.read_with(cx, |p, _| p.test_ssh(Section::GlobalSshKeys))
            .is_none()
    );
    // The account page is open to this user.
    show(&pane, Section::AccountSshKeys, cx);
    assert!(
        pane.read_with(cx, |p, _| p.test_ssh(Section::AccountSshKeys))
            .is_some()
    );
    env.store.shutdown();
}

#[gpui::test]
async fn an_older_server_gives_a_clear_text(cx: &mut TestAppContext) {
    let rt = runtime();
    let (env, cx) = start(rt, cx, |f| f.set_ssh_keys_supported(false));
    let (_pane, page) = page(&env, ws_target(&env), Section::AccountSshKeys, cx);
    wait_for(cx, "the error", |cx| {
        page.read_with(cx, |p, _| p.test_load_error().is_some())
    });
    let text = page.read_with(cx, |p, _| p.test_load_error().unwrap().to_owned());
    assert!(text.contains("no SSH keys yet"), "{text}");
    env.store.shutdown();
}

#[test]
fn an_error_with_a_secret_is_replaced() {
    use super::ssh_keys::scrub;
    use perry_client_core::Error;
    let api = |m: &str| Error::Api {
        status: 400,
        code: "invalid_request".into(),
        message: m.into(),
    };
    // A plain message stays.
    let kept = scrub(api("the key is not in the OpenSSH format"), KEY.lines());
    assert!(matches!(kept, Error::Api { .. }));
    // A message that has the passphrase, or a line of the key, goes.
    let gone = scrub(api("bad passphrase test-pass-phrase"), [PASS].into_iter());
    assert!(matches!(gone, Error::Network(ref t) if t.is_empty()));
    let gone = scrub(api("cannot read AAAAtestonly"), KEY.lines());
    let text = format!("{gone} {gone:?}");
    assert!(!text.contains("AAAAtestonly"));
}
