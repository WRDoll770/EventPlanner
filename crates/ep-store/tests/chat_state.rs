//! Prüft gelesene und stumme Chats mit einer echten Datenbank.

use ep_core::{AccountName, ChatState, ChatTarget, Id, Mutes, ReadMarks, Timestamp, WallTime};
use ep_store::{LocalLogin, Store};
use tempfile::TempDir;

const KIM: Id = Id::from_u128(1);
const ALEX: Id = Id::from_u128(2);
const GALA: ChatTarget = ChatTarget::Project(Id::from_u128(0xa0));
const DIRECT: ChatTarget = ChatTarget::Person(KIM);
const NOW: WallTime = at(1_000);

const fn at(millis: u64) -> WallTime {
    WallTime::from_unix_millis(millis)
}

async fn open(directory: &TempDir, name: &str) -> Store {
    Store::open(directory.path().join(name)).await.unwrap()
}

async fn with_accounts(directory: &TempDir) -> Store {
    let store = open(directory, "test.db").await;
    let login = |id, name| LocalLogin {
        id,
        name: AccountName::new(name).unwrap(),
        password_hash: "unbenutzt".to_owned(),
        is_temporary: false,
    };
    let kim = store.complete_setup(&login(KIM, "Kim")).await.unwrap();
    kim.unwrap();
    let alex = store.create_local_login(&login(ALEX, "Alex")).await;
    assert!(alex.unwrap());
    store
}

/// Ein Gerät, das bis `sent` alles aus diesem Chat gelesen und ihn dann stumm
/// geschaltet hat.
fn device(chat: ChatTarget, sent: u64) -> ChatState {
    let mut read = ReadMarks::new(at(5));
    let writer = Id::from_u128(0x10);
    let last = Timestamp::from_parts(at(sent), 0, writer);
    read.seen.insert((chat, writer), last);
    let mut muted = Mutes::default();
    muted.set(chat, true, at(sent));
    ChatState { read, muted }
}

#[tokio::test]
async fn devices_of_a_person_share_their_state() {
    let directory = TempDir::new().unwrap();
    let store = with_accounts(&directory).await;
    assert_eq!(store.chat_state(ALEX).await.unwrap(), ChatState::default());

    let (phone, laptop) = (device(GALA, 20), device(DIRECT, 30));
    let first = store.merge_chat_state(ALEX, &phone, NOW).await.unwrap();
    assert_eq!(first, phone);
    let both = store.merge_chat_state(ALEX, &laptop, NOW).await.unwrap();
    let mut expected = phone.clone();
    expected.merge(&laptop);
    assert_eq!(both, expected);
    // Kim erfährt davon nichts.
    assert_eq!(store.chat_state(KIM).await.unwrap(), ChatState::default());

    store.close().await;
    let store = open(&directory, "test.db").await;
    assert_eq!(store.chat_state(ALEX).await.unwrap(), expected);
    store.check_everything().await.unwrap();

    assert!(store.delete_account(KIM, ALEX, NOW).await.unwrap());
    assert_eq!(store.chat_state(ALEX).await.unwrap(), ChatState::default());
}

/// Ein Handy mit falscher Uhr macht nicht alles Künftige gelesen.
#[tokio::test]
async fn times_in_the_future_do_not_count() {
    let directory = TempDir::new().unwrap();
    let store = with_accounts(&directory).await;
    let state = ChatState {
        read: ReadMarks::new(at(u64::MAX)),
        muted: Mutes::default(),
    };
    let saved = store.merge_chat_state(ALEX, &state, NOW).await.unwrap();
    assert_eq!(saved.read.since, Some(NOW));
}

/// Server 2 muss wissen, wer nicht gestört werden will. Gelesenes ändert sich zu
/// oft dafür.
#[tokio::test]
async fn only_mutes_go_to_the_second_server() {
    let directory = TempDir::new().unwrap();
    let store = with_accounts(&directory).await;
    let revision = async || store.copy_revision().await.unwrap();
    let before = revision().await;
    let mut state = ChatState {
        read: ReadMarks::new(at(5)),
        muted: Mutes::default(),
    };
    store.merge_chat_state(ALEX, &state, NOW).await.unwrap();
    assert_eq!(revision().await, before);

    state.muted.set(GALA, true, at(7));
    store.merge_chat_state(ALEX, &state, NOW).await.unwrap();
    let after = revision().await;
    assert!(after > before);
    store.merge_chat_state(ALEX, &state, NOW).await.unwrap();
    assert_eq!(revision().await, after);

    let second = open(&directory, "second.db").await;
    let copy = store.server_copy().await.unwrap();
    second.replace_with_copy(&copy.tables).await.unwrap();
    let there = second.chat_state(ALEX).await.unwrap();
    assert_eq!(there.muted, state.muted);
    assert_eq!(there.read, ReadMarks::default());
}
