use std::env;

use pimalaya_cli::build::{features_env, git_envs, target_envs};

/// The backends opening a socket, which share the TLS and proxy machinery.
const NETWORK: &[&str] = &[
    "IMAP", "JMAP", "CALDAV", "CARDDAV", "MSGRAPH", "GMAIL", "GCAL", "GPEOPLE",
];
/// The DAV backends, which share one WebDAV poll.
const DAV: &[&str] = &["CALDAV", "CARDDAV"];
/// The vendor REST APIs, bearer-only and polled.
const API: &[&str] = &["MSGRAPH", "GMAIL", "GCAL", "GPEOPLE"];
/// The backends opening their sessions through an io-pim endpoint, set as
/// `endpoint`.
const ENDPOINT: &[&str] = &[
    "IMAP", "JMAP", "CALDAV", "CARDDAV", "MSGRAPH", "GMAIL", "GCAL", "GPEOPLE",
];
/// The backends firing the alarms of a calendar.
const ALARM: &[&str] = &["CALDAV", "PIMDIR"];
/// The backends firing the birthdays and anniversaries of an addressbook.
const BIRTHDAY: &[&str] = &["CARDDAV", "PIMDIR"];

fn main() {
    features_env(include_str!("./Cargo.toml"));
    target_envs();
    git_envs();

    // NOTE: `backend`, `network`, `api`, `dav`, `alarm`, `birthday` and
    // `firing` collapse the repeated backend feature lists: `backend` is
    // set when any backend reporting changes is enabled (pimdir reports
    // none), which is what makes the watch vocabulary and the hook runner
    // reachable, `network` when any backend opening a socket is, `api`
    // when any vendor REST API is, `dav` when either DAV backend is,
    // `alarm` when any backend firing the alarms of a calendar is,
    // `birthday` when any firing the dates of an addressbook is, and
    // `firing` when either is. Cargo exports `CARGO_FEATURE_<NAME>` for
    // every enabled feature.
    println!("cargo::rustc-check-cfg=cfg(backend)");
    println!("cargo::rustc-check-cfg=cfg(network)");
    println!("cargo::rustc-check-cfg=cfg(api)");
    println!("cargo::rustc-check-cfg=cfg(dav)");
    println!("cargo::rustc-check-cfg=cfg(endpoint)");
    println!("cargo::rustc-check-cfg=cfg(alarm)");
    println!("cargo::rustc-check-cfg=cfg(birthday)");
    println!("cargo::rustc-check-cfg=cfg(firing)");

    let enabled = |feature: &&str| env::var_os(format!("CARGO_FEATURE_{feature}")).is_some();

    if API.iter().any(enabled) {
        println!("cargo::rustc-cfg=api");
    }

    if DAV.iter().any(enabled) {
        println!("cargo::rustc-cfg=dav");
    }

    if ENDPOINT.iter().any(enabled) {
        println!("cargo::rustc-cfg=endpoint");
    }

    if ALARM.iter().any(enabled) {
        println!("cargo::rustc-cfg=alarm");
    }

    if BIRTHDAY.iter().any(enabled) {
        println!("cargo::rustc-cfg=birthday");
    }

    if ALARM.iter().chain(BIRTHDAY).any(enabled) {
        println!("cargo::rustc-cfg=firing");
    }

    if NETWORK.iter().any(enabled) {
        println!("cargo::rustc-cfg=network");
        println!("cargo::rustc-cfg=backend");
    } else if enabled(&"MAILDIR") {
        println!("cargo::rustc-cfg=backend");
    }
}
