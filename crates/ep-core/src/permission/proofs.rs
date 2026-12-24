//! Beweise für `cargo kani -p ep-core`. `kani::any()` steht für jeden möglichen Wert.

use super::*;

fn any_keycloak_role() -> Option<KeycloakAdminRole> {
    kani::any::<bool>().then_some(KeycloakAdminRole(()))
}

/// Jede Person, die sich über einen der beiden Wege anmelden kann.
fn any_person() -> Person {
    let account = kani::any();
    if kani::any() {
        Person::from_local_login(account, &kani::any())
    } else {
        Person::from_keycloak_login(account, any_keycloak_role())
    }
}

/// Keine Rechteänderung macht jemanden zum Admin, egal wer ändert, welches
/// Konto betroffen ist und wie sich die Person danach anmeldet.
///
/// Die Konten sind beliebig, darum gilt das auch für jede Folge von Änderungen.
#[kani::proof]
fn permission_change_never_makes_an_admin() {
    let before: Account = kani::any();
    let setup: InitialSetup = kani::any();
    let result = any_person().change_permission(before, kani::any(), kani::any());
    kani::cover!(result.is_ok(), "eine Änderung gelingt");

    if let Ok(after) = result {
        assert!(after.id() == before.id());
        assert!(
            Person::from_local_login(after, &setup).is_admin()
                == Person::from_local_login(before, &setup).is_admin()
        );
        // Ohne Rolle im Token bleibt die Person auch über Keycloak kein Admin.
        assert!(!Person::from_keycloak_login(after, None).is_admin());
    }
}

/// Wer kein Admin ist, ändert keine Rechte, auch nicht die eigenen.
#[kani::proof]
fn only_admins_change_permissions() {
    let actor = any_person();
    kani::assume(!actor.is_admin());
    let target = if kani::any() {
        actor.account()
    } else {
        kani::any()
    };
    kani::cover!(target.id() == actor.account().id(), "eigenes Konto");
    kani::cover!(target.id() != actor.account().id(), "fremdes Konto");

    assert!(actor.change_permission(target, kani::any(), kani::any()) == Err(Denied::NotAdmin));
}

/// Nur Admins legen Konten an. Ein neues Konto hat keine Rechte und ist auch nach
/// der Anmeldung kein Admin, solange es nicht das Konto aus der Einrichtung ist.
#[kani::proof]
#[kani::unwind(6)]
fn new_account_has_no_rights() {
    let actor = any_person();
    let id: Id = kani::any();
    let setup: InitialSetup = kani::any();
    let result = actor.create_account(id);
    kani::cover!(result.is_ok(), "ein Konto entsteht");

    assert!(result.is_ok() == actor.is_admin());
    if let Ok(account) = result {
        assert!(account.id() == id);
        assert!(!account.permissions().contains(kani::any()));
        let person = Person::from_local_login(account, &setup);
        assert!(person.is_admin() == (setup.local_admin() == Some(id)));
    }
}

/// Eine Änderung trifft genau das gewählte Recht.
#[kani::proof]
fn change_affects_only_the_chosen_permission() {
    let target: Account = kani::any();
    let changed: Permission = kani::any();
    let other: Permission = kani::any();
    let enabled = kani::any();
    let result = any_person().change_permission(target, changed, enabled);
    kani::cover!(result.is_ok(), "eine Änderung gelingt");

    if let Ok(after) = result {
        assert!(after.permissions().contains(changed) == enabled);
        if other != changed {
            assert!(after.permissions().contains(other) == target.permissions().contains(other));
        }
    }
}

/// Lesen und Schreiben hängen in keinem Bereich zusammen: Wer kein Admin ist,
/// liest genau mit dem Leserecht und schreibt genau mit dem Schreibrecht. Welche
/// Rechte er sonst hat, ändert daran nichts.
#[kani::proof]
fn reading_and_writing_are_independent() {
    let person = any_person();
    kani::assume(!person.is_admin());
    let area: Area = kani::any();
    let object = ObjectRef {
        project: kani::any(),
        object: kani::any(),
    };
    let permissions = person.account().permissions();
    let may_read = person.check_reading(area, object).is_ok();
    let may_write = person.check(area.write(), area.object(object)).is_ok();
    kani::cover!(may_write && !may_read, "nur schreiben");
    kani::cover!(may_read && !may_write, "nur lesen");

    assert!(may_read == permissions.contains(area.read()));
    assert!(may_write == permissions.contains(area.write()));
}

/// Ohne „Dateien lesen“ sieht niemand außer Admins eine Datei, auch keine
/// freigegebene. Mit ihm fehlen nur die nicht freigegebenen.
#[kani::proof]
fn files_need_the_right_to_read() {
    let person = any_person();
    let is_shared: bool = kani::any();
    let has = |permission| person.is_admin() || person.account().permissions().contains(permission);
    let reads = person.reads_file(kani::any(), is_shared);
    kani::cover!(reads && !person.is_admin(), "ohne Admin zu sein");

    let sees_all_files = has(Permission::ViewAllFiles);
    assert!(reads == (has(Permission::ReadFiles) && (is_shared || sees_all_files)));
}

/// Nach der Einrichtung bleibt es bei dem einen lokalen Admin.
#[kani::proof]
fn setup_completes_only_once() {
    let mut setup = InitialSetup::open();
    let first: Id = kani::any();
    let second: Id = kani::any();

    assert!(setup.local_admin().is_none());
    assert!(setup.complete(first).is_ok());
    assert!(setup.complete(second) == Err(SetupAlreadyCompleted));
    assert!(setup.local_admin() == Some(first));
}

/// Fehlt ein neues Recht in `Permission::ALL`, ginge es beim Speichern verloren.
#[kani::proof]
#[kani::unwind(23)]
fn every_permission_is_listed() {
    let permission: Permission = kani::any();
    assert!(Permission::ALL.contains(&permission));
}

/// Niemand setzt über die Schnittstelle das Passwort des lokalen Admins neu, auch
/// kein Admin. Bei allen anderen Konten dürfen es genau die Admins.
#[kani::proof]
fn password_of_the_local_admin_is_never_reset() {
    let actor = any_person();
    let target: Id = kani::any();
    let setup: InitialSetup = kani::any();
    let is_local_admin = setup.local_admin() == Some(target);
    let result = actor.check_password_reset(target, &setup);
    kani::cover!(result.is_ok(), "ein Admin darf");
    kani::cover!(actor.is_admin() && is_local_admin, "ein Admin versucht es");

    assert!(result.is_ok() == (actor.is_admin() && !is_local_admin));
}

/// Die Anmeldung über Keycloak stellt nur ein, wessen Konto bei der Einrichtung
/// entstanden ist. Die Adminrolle aus Keycloak genügt nicht.
#[kani::proof]
fn only_the_local_admin_changes_login_settings() {
    let actor = any_person();
    let setup: InitialSetup = kani::any();
    let result = actor.check_login_settings(&setup);
    kani::cover!(result.is_ok(), "der lokale Admin darf");
    kani::cover!(
        result.is_err() && actor.is_admin(),
        "ein anderer Admin darf nicht"
    );

    assert!(result.is_ok() == (setup.local_admin() == Some(actor.account().id())));
}

/// Den lokalen Admin sperrt niemand, auch kein Admin. Bei allen anderen Konten
/// dürfen es genau die Admins.
#[kani::proof]
fn local_admin_is_never_blocked() {
    let actor = any_person();
    let target: Id = kani::any();
    let setup: InitialSetup = kani::any();
    let is_local_admin = setup.local_admin() == Some(target);
    let result = actor.check_blocking(target, &setup);
    kani::cover!(result.is_ok(), "ein Admin darf");
    kani::cover!(actor.is_admin() && is_local_admin, "ein Admin versucht es");

    assert!(result.is_ok() == (actor.is_admin() && !is_local_admin));
}

/// Den lokalen Admin löscht niemand, und niemand löscht sich selbst. Alle anderen
/// Konten dürfen genau die Admins löschen.
#[kani::proof]
fn local_admin_and_own_account_are_never_deleted() {
    let actor = any_person();
    let target: Id = kani::any();
    let setup: InitialSetup = kani::any();
    let is_local_admin = setup.local_admin() == Some(target);
    let is_own = actor.account().id() == target;
    let result = actor.check_deletion(target, &setup);
    kani::cover!(result.is_ok(), "ein Admin darf");
    kani::cover!(actor.is_admin() && is_local_admin, "beim lokalen Admin");
    kani::cover!(
        actor.is_admin() && is_own && !is_local_admin,
        "beim eigenen Konto"
    );

    assert!(result.is_ok() == (actor.is_admin() && !is_local_admin && !is_own));
}

/// Was in einem Projekt gilt, macht niemanden zum Admin und ändert kein Recht, das
/// für den ganzen Server gilt.
#[kani::proof]
fn project_access_stays_in_the_project() {
    let person = any_person();
    let access: ProjectAccess = kani::any();
    let inside = person.within(access);
    let permission: Permission = kani::any();
    let has = |person: Person| person.account().permissions().contains(permission);
    kani::cover!(has(inside) && !has(person), "ein Recht kommt dazu");
    kani::cover!(!has(inside) && has(person), "ein Recht fällt weg");

    assert!(inside.is_admin() == person.is_admin());
    assert!(inside.account().id() == person.account().id());
    if !permission.is_for_projects() || access == ProjectAccess::GENERAL {
        assert!(has(inside) == has(person));
    }
}

/// Ein ausdrückliches Verbot geht vor. Sonst genügt es, wenn die Person etwas allgemein,
/// mit ihrer Rolle oder mit ihrem Eintrag darf. Owner dürfen alles.
#[kani::proof]
fn only_an_explicit_ban_takes_a_general_right() {
    let person = any_person();
    let (role, exceptions): (PermissionSet, Exceptions) = (kani::any(), kani::any());
    let is_owner = kani::any();
    let entry = ProjectEntry {
        role: None,
        exceptions,
    };
    let access = entry.access(is_owner, role);
    let permission: Permission = kani::any();
    kani::assume(permission.is_for_projects());
    let is_general = person.account().permissions().contains(permission);
    let is_banned = exceptions.revoked().contains(permission);
    let is_given = role.contains(permission) || exceptions.granted().contains(permission);
    let expected = is_owner || (is_general || is_given) && !is_banned;
    kani::cover!(expected && !is_owner && !is_given, "nur allgemein erlaubt");
    kani::cover!(expected && !is_owner && !is_general, "nur hier erlaubt");
    kani::cover!(!expected && is_general, "hier verboten");

    let inside = person.within(access).account().permissions();
    assert!(inside.contains(permission) == expected);
}

/// Was ein Gerät sich vom Server gemerkt hat, gilt genau so, auch wenn sich die
/// allgemeinen Rechte unterscheiden.
#[kani::proof]
fn remembered_rights_are_exact() {
    let person = any_person();
    let permissions: PermissionSet = kani::any();
    let inside = person.within(ProjectAccess::exactly(permissions));
    let permission: Permission = kani::any();
    kani::assume(permission.is_for_projects());
    assert!(
        inside.account().permissions().contains(permission) == permissions.contains(permission)
    );
}

/// Rechte im Projekt vergeben genau seine Owner und Admins, und nie eins, das für
/// den ganzen Server gilt. Owner bestimmen nur Admins.
#[kani::proof]
fn owners_grant_only_project_rights() {
    let actor = any_person();
    let access: ProjectAccess = kani::any();
    let permission: Permission = kani::any();
    let result = actor.check_granting(access, permission);
    kani::cover!(result.is_ok() && !actor.is_admin(), "ein Owner darf");

    let manages = actor.is_admin() || access.is_owner;
    assert!(result.is_ok() == (manages && permission.is_for_projects()));
    assert!(actor.check_managing_project(access).is_ok() == manages);
    assert!(actor.check_changing_owners().is_ok() == actor.is_admin());
}

/// Eine Abweichung trifft genau das gewählte Recht.
#[kani::proof]
fn exception_affects_only_the_chosen_permission() {
    let before: Exceptions = kani::any();
    let (changed, other): (Permission, Permission) = (kani::any(), kani::any());
    let enabled: Option<bool> = kani::any();
    let after = before.with(changed, enabled);

    assert!(after.granted().contains(changed) == (enabled == Some(true)));
    assert!(after.revoked().contains(changed) == (enabled == Some(false)));
    if other != changed {
        assert!(after.granted().contains(other) == before.granted().contains(other));
        assert!(after.revoked().contains(other) == before.revoked().contains(other));
    }
}
