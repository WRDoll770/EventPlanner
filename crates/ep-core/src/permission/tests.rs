use super::*;

const ADMIN: Id = Id::from_u128(1);
const USER: Id = Id::from_u128(2);
const OTHER: Id = Id::from_u128(3);

fn completed_setup() -> InitialSetup {
    let mut setup = InitialSetup::open();
    setup.complete(ADMIN).unwrap();
    setup
}

fn local(id: Id, permissions: PermissionSet) -> Person {
    Person::from_local_login(Account::new(id, permissions), &completed_setup())
}

/// Keines, alle, jede Auswahl von einem oder zwei Rechten und jeweils das
/// Gegenteil davon. Jede Kombination prüfen die Beweise.
fn all_sets() -> impl Iterator<Item = PermissionSet> {
    let pairs = Permission::ALL
        .into_iter()
        .flat_map(|first| Permission::ALL.map(|second| [first, second]));
    let chosen = pairs.flat_map(|pair| {
        let others = Permission::ALL
            .into_iter()
            .filter(move |p| !pair.contains(p));
        [pair.into_iter().collect(), others.collect()]
    });
    [PermissionSet::EMPTY, Permission::ALL.into_iter().collect()]
        .into_iter()
        .chain(chosen)
}

fn matching_object(permission: Permission) -> Object {
    let id = Id::from_u128(7);
    match permission {
        Permission::ReadProjects | Permission::EditProjects => Object::Project(id),
        Permission::ReadFiles
        | Permission::ViewAllFiles
        | Permission::WriteFiles
        | Permission::DownloadFiles => Object::File(id),
        Permission::ReadMaterial | Permission::EditMaterial => Object::Material(id),
        Permission::ReadWiki | Permission::EditWiki => Object::WikiPage(id),
        Permission::ReadChat | Permission::WriteChat => Object::ChatMessage(id),
        Permission::ReadDirect | Permission::WriteDirect => Object::DirectMessage(id),
        Permission::ReadGdtf | Permission::WriteGdtf | Permission::DeleteGdtf => Object::Gdtf(id),
        Permission::ReadPlugins | Permission::WritePlugins | Permission::DeletePlugins => {
            Object::Plugin(id)
        }
        Permission::ResolveConflicts => Object::Conflict(id),
        Permission::ShareTemporarily => Object::TempShare,
    }
}

#[test]
fn user_may_do_exactly_what_is_switched_on() {
    for set in all_sets() {
        for permission in Permission::ALL {
            let expected = if set.contains(permission) {
                Ok(())
            } else {
                Err(Denied::MissingPermission(permission))
            };
            let person = local(USER, set);
            assert_eq!(
                person.check(permission, matching_object(permission)),
                expected
            );
        }
    }
}

#[test]
fn writing_does_not_include_reading_nor_the_other_way_round() {
    for area in Area::ALL {
        let object = ObjectRef {
            project: OTHER,
            object: Id::from_u128(7),
        };
        let may = |person: Person| {
            let write = person.check(area.write(), area.object(object));
            (person.check_reading(area, object).is_ok(), write.is_ok())
        };
        let with = |permission| local(USER, [permission].into_iter().collect());
        assert_eq!(may(with(area.read())), (true, false), "{area}");
        assert_eq!(may(with(area.write())), (false, true), "{area}");
        assert_eq!(may(local(USER, PermissionSet::EMPTY)), (false, false));
        assert_eq!(may(local(ADMIN, PermissionSet::EMPTY)), (true, true));
        assert!(area.read().to_string().ends_with(" lesen"));
        assert!(area.write().to_string().ends_with(" schreiben"));
    }
}

#[test]
fn files_are_visible_only_with_the_right_to_read() {
    let (read, all) = (Permission::ReadFiles, Permission::ViewAllFiles);
    let others = [Permission::WriteFiles, Permission::DownloadFiles];
    for (permissions, unshared, shared) in [
        (&[][..], false, false),
        (&others, false, false),
        (&[all], false, false),
        (&[read], false, true),
        (&[read, all], true, true),
    ] {
        let person = local(USER, permissions.iter().copied().collect());
        assert_eq!(person.reads_file(OTHER, false), unshared, "{permissions:?}");
        assert_eq!(person.reads_file(OTHER, true), shared, "{permissions:?}");
    }
    assert!(local(ADMIN, PermissionSet::EMPTY).reads_file(OTHER, false));
}

#[test]
fn admin_needs_no_single_permissions() {
    for permission in Permission::ALL {
        let admin = local(ADMIN, PermissionSet::EMPTY);
        assert_eq!(admin.check(permission, matching_object(permission)), Ok(()));
    }
}

#[test]
fn permission_does_not_carry_over_to_other_objects() {
    let everything = Permission::ALL.into_iter().collect();
    for person in [local(USER, everything), local(ADMIN, everything)] {
        for permission in Permission::ALL {
            let object = matching_object(permission);
            // Auch hier gibt es Dateien zum Herunterladen.
            let has_files = |other: Object| {
                permission == Permission::DownloadFiles
                    && matches!(
                        other,
                        Object::ChatMessage(_)
                            | Object::DirectMessage(_)
                            | Object::Gdtf(_)
                            | Object::Plugin(_)
                    )
            };
            let has_other_object = |other: &Permission| {
                let other = matching_object(*other);
                other != object && !has_files(other)
            };
            for other in Permission::ALL.into_iter().filter(has_other_object) {
                assert_eq!(
                    person.check(permission, matching_object(other)),
                    Err(Denied::WrongObject(permission))
                );
            }
        }
    }
}

#[test]
fn permissions_survive_saving_and_loading() {
    for set in all_sets() {
        assert_eq!(set.iter().collect::<PermissionSet>(), set);
    }
}

#[test]
fn admin_switches_single_permissions() {
    let admin = local(ADMIN, PermissionSet::EMPTY);
    for before in all_sets() {
        for permission in Permission::ALL {
            for enabled in [true, false] {
                let target = Account::new(USER, before);
                let after = admin
                    .change_permission(target, permission, enabled)
                    .unwrap();

                assert_eq!(after.id(), USER);
                for p in Permission::ALL {
                    let expected = if p == permission {
                        enabled
                    } else {
                        before.contains(p)
                    };
                    assert_eq!(after.permissions().contains(p), expected);
                }
                // Auch mit allen Rechten bleibt die Person ein normales Konto.
                assert!(!local(USER, after.permissions()).is_admin());
            }
        }
    }
}

#[test]
fn users_change_no_permissions_not_even_their_own() {
    for set in all_sets() {
        let user = local(USER, set);
        for target in [user.account(), Account::new(OTHER, set)] {
            for permission in Permission::ALL {
                for enabled in [true, false] {
                    assert_eq!(
                        user.change_permission(target, permission, enabled),
                        Err(Denied::NotAdmin)
                    );
                }
            }
        }
    }
}

#[test]
fn before_setup_nobody_is_a_local_admin() {
    let account = Account::new(ADMIN, PermissionSet::EMPTY);
    assert!(!Person::from_local_login(account, &InitialSetup::open()).is_admin());
}

#[test]
fn second_setup_fails_and_keeps_the_first_admin() {
    let mut setup = completed_setup();
    assert_eq!(setup.complete(OTHER), Err(SetupAlreadyCompleted));
    assert_eq!(setup.complete(ADMIN), Err(SetupAlreadyCompleted));
    assert_eq!(setup.local_admin(), Some(ADMIN));
    let other = Account::new(OTHER, PermissionSet::EMPTY);
    assert!(!Person::from_local_login(other, &setup).is_admin());
}

#[test]
fn keycloak_admin_needs_exactly_the_configured_role() {
    let is_admin = |roles: &[&str], admin_role: &str| {
        let role = KeycloakAdminRole::from_verified_token(roles, admin_role);
        Person::from_keycloak_login(Account::new(USER, PermissionSet::EMPTY), role).is_admin()
    };

    assert!(is_admin(&["crew", "planner-admin"], "planner-admin"));

    assert!(!is_admin(&[], "planner-admin"));
    assert!(!is_admin(&["crew"], "planner-admin"));
    assert!(!is_admin(&["Planner-Admin"], "planner-admin"));
    assert!(!is_admin(&["planner-admin-test"], "planner-admin"));
    assert!(!is_admin(&["admin"], "planner-admin"));
    // Ohne eingestellte Rolle darf auch ein leerer Eintrag im Token nichts bewirken.
    assert!(!is_admin(&["", " "], ""));
    assert!(!is_admin(&["", " "], " "));
}

#[test]
fn keycloak_login_needs_the_access_or_the_admin_role() {
    let (access, admin) = (Some("planner"), Some("planner-admin"));
    for (roles, access_role, admin_role, expected) in [
        (&["crew", "planner"][..], access, admin, true),
        (&["planner-admin"], access, admin, true),
        (&["planner"], access, None, true),
        (&["planner-admin"], None, admin, true),
        (&[], access, admin, false),
        (&["crew"], access, admin, false),
        (
            &["Planner", "planner ", "planner-test"],
            access,
            admin,
            false,
        ),
        // Was nicht eingestellt ist, öffnet auch nichts.
        (&["planner-admin"], access, None, false),
        (&["planner"], None, admin, false),
        (&["planner", "planner-admin"], None, None, false),
        (&["", " "], Some(""), Some(" "), false),
    ] {
        assert_eq!(
            keycloak_allows_login(roles, access_role, admin_role),
            expected,
            "{roles:?} {access_role:?} {admin_role:?}"
        );
    }
}

#[test]
fn keycloak_login_ignores_the_local_admin() {
    let account = Account::new(ADMIN, PermissionSet::EMPTY);
    assert!(!Person::from_keycloak_login(account, None).is_admin());
}

#[test]
fn reasons_are_readable() {
    let user = local(USER, PermissionSet::EMPTY);
    let project = Object::Project(OTHER);
    let text = |result: Result<(), Denied>| result.unwrap_err().to_string();

    assert_eq!(
        text(user.check(Permission::EditProjects, project)),
        "Dafür fehlt das Recht „Projekte schreiben“"
    );
    assert_eq!(
        text(user.check(Permission::EditMaterial, project)),
        "Das Recht „Material schreiben“ gilt hierfür nicht"
    );
    assert_eq!(Denied::NotAdmin.to_string(), "Das dürfen nur Admins");
}

#[test]
fn only_admins_create_accounts_and_new_ones_have_no_rights() {
    let admin = local(ADMIN, PermissionSet::EMPTY);
    let account = admin.create_account(OTHER).unwrap();
    assert_eq!(account, Account::new(OTHER, PermissionSet::EMPTY));
    assert!(!Person::from_local_login(account, &completed_setup()).is_admin());

    for set in all_sets() {
        assert_eq!(
            local(USER, set).create_account(OTHER),
            Err(Denied::NotAdmin)
        );
    }
}

#[test]
fn admins_reset_every_password_except_the_local_admins() {
    let setup = completed_setup();
    let role = KeycloakAdminRole::from_verified_token(&["admin"], "admin");
    let from_keycloak =
        Person::from_keycloak_login(Account::new(OTHER, PermissionSet::EMPTY), role);
    for admin in [local(ADMIN, PermissionSet::EMPTY), from_keycloak] {
        assert_eq!(admin.check_password_reset(USER, &setup), Ok(()));
        assert_eq!(
            admin.check_password_reset(ADMIN, &setup),
            Err(Denied::LocalAdminPassword)
        );
    }
    let user = local(USER, Permission::ALL.into_iter().collect());
    for target in [ADMIN, USER, OTHER] {
        assert_eq!(
            user.check_password_reset(target, &setup),
            Err(Denied::NotAdmin)
        );
    }
}

#[test]
fn only_the_local_admin_changes_login_settings() {
    let setup = completed_setup();
    let admin = local(ADMIN, PermissionSet::EMPTY);
    assert_eq!(admin.check_login_settings(&setup), Ok(()));
    let role = KeycloakAdminRole::from_verified_token(&["admin"], "admin");
    let from_keycloak =
        Person::from_keycloak_login(Account::new(OTHER, PermissionSet::EMPTY), role);
    assert!(from_keycloak.is_admin());
    let user = local(USER, Permission::ALL.into_iter().collect());
    for person in [from_keycloak, user] {
        assert_eq!(
            person.check_login_settings(&setup),
            Err(Denied::NotLocalAdmin)
        );
    }
    assert_eq!(
        admin.check_login_settings(&InitialSetup::open()),
        Err(Denied::NotLocalAdmin)
    );
}

#[test]
fn admins_block_every_account_except_the_local_admin() {
    let setup = completed_setup();
    let role = KeycloakAdminRole::from_verified_token(&["admin"], "admin");
    let from_keycloak =
        Person::from_keycloak_login(Account::new(OTHER, PermissionSet::EMPTY), role);
    for admin in [local(ADMIN, PermissionSet::EMPTY), from_keycloak] {
        assert_eq!(admin.check_account_overview(), Ok(()));
        assert_eq!(admin.check_blocking(USER, &setup), Ok(()));
        assert_eq!(
            admin.check_blocking(ADMIN, &setup),
            Err(Denied::LocalAdminBlocked)
        );
    }
    let user = local(USER, Permission::ALL.into_iter().collect());
    assert_eq!(user.check_account_overview(), Err(Denied::NotAdmin));
    for target in [ADMIN, USER, OTHER] {
        assert_eq!(user.check_blocking(target, &setup), Err(Denied::NotAdmin));
    }
}

#[test]
fn admins_delete_every_account_except_their_own_and_the_local_admin() {
    let setup = completed_setup();
    let role = KeycloakAdminRole::from_verified_token(&["admin"], "admin");
    let from_keycloak =
        Person::from_keycloak_login(Account::new(OTHER, PermissionSet::EMPTY), role);
    let local_admin = local(ADMIN, PermissionSet::EMPTY);
    for admin in [local_admin, from_keycloak] {
        assert_eq!(admin.check_deletion(USER, &setup), Ok(()));
        assert_eq!(
            admin.check_deletion(ADMIN, &setup),
            Err(Denied::LocalAdminDeleted)
        );
    }
    assert_eq!(local_admin.check_deletion(OTHER, &setup), Ok(()));
    assert_eq!(
        from_keycloak.check_deletion(OTHER, &setup),
        Err(Denied::OwnAccountDeleted)
    );
    let user = local(USER, Permission::ALL.into_iter().collect());
    for target in [ADMIN, USER, OTHER] {
        assert_eq!(user.check_deletion(target, &setup), Err(Denied::NotAdmin));
    }
}

#[test]
fn codes_name_exactly_one_permission() {
    let codes = Permission::ALL.map(Permission::code);
    assert_eq!(
        codes,
        [
            "read_projects",
            "edit_projects",
            "read_files",
            "view_all_files",
            "write_files",
            "download_files",
            "read_material",
            "edit_material",
            "read_wiki",
            "edit_wiki",
            "read_chat",
            "write_chat",
            "read_direct",
            "write_direct",
            "read_gdtf",
            "write_gdtf",
            "delete_gdtf",
            "read_plugins",
            "write_plugins",
            "delete_plugins",
            "resolve_conflicts",
            "share_temporarily"
        ]
    );
    assert_eq!(codes.map(Permission::from_code), Permission::ALL.map(Some));
    for unknown in ["", "admin", "Edit_Projects"] {
        assert_eq!(Permission::from_code(unknown), None);
    }
}
