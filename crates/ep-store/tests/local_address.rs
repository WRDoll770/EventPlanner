//! Prüft die Adresse im lokalen Netz mit einer echten Datenbank.

use ep_store::Store;
use tempfile::TempDir;

#[tokio::test]
async fn address_is_replaced_removed_and_kept() {
    let directory = TempDir::new().unwrap();
    let path = directory.path().join("test.db");
    let store = Store::open(&path).await.unwrap();
    assert_eq!(store.local_address().await.unwrap(), None);
    for address in ["https://alt.example.com", "https://lan.example.com"] {
        store.set_local_address(Some(address)).await.unwrap();
    }
    store.close().await;

    let store = Store::open(&path).await.unwrap();
    let address = store.local_address().await.unwrap();
    assert_eq!(address.as_deref(), Some("https://lan.example.com"));
    // Server 2 steht meist in einem anderen Netz.
    let copy = store.server_copy().await.unwrap();
    assert!(copy.tables.iter().all(|copy| copy.table != "local_address"));
    for _ in 0..2 {
        store.set_local_address(None).await.unwrap();
        assert_eq!(store.local_address().await.unwrap(), None);
    }
}
