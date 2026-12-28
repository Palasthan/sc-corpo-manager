use super::*;
use std::io::Write;
const ID: &str = "11111111-2222-3333-4444-555555555555";

fn change(id: &str, second: u32, kind: &str, player: u64) -> String {
    format!(
        "<2026-01-01T09:59:{second:02}.000Z> [Notice] <{kind}> Received {kind} push message for: mission_id {id} - player_id {player} [Info]\n"
    )
}

#[test]
fn counts_only_active_players_for_the_completed_mission_across_sessions() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("logbackups");
    fs::create_dir(&dir).unwrap();
    let mut log = HEADER.to_owned();
    for (id, second, kind, player) in [
        (ID, 1, "PlayerJoined", 1),
        (ID, 2, "PlayerJoined", 2),
        (ID, 2, "PlayerJoined", 2),
        (ID, 4, "PlayerJoined", 3),
        (DEF, 5, "PlayerJoined", 4),
        (ID, 8, "PlayerLeft", 2),
        (ID, 9, "PlayerJoined", 5),
    ] {
        log += &change(id, second, kind, player);
    }
    log += &format!(
        "<2026-01-01T09:59:07.000Z> <MissionEnded> Received MissionEnded push message for: mission_id {ID} - mission_state MISSION_STATE_COMPLETED\n"
    );
    fs::write(dir.join("a.log"), log).unwrap();
    let path = root.path().join("cache.json");
    let mut h = History::default();
    h.scan(root.path(), "Ada", |_, _| true).unwrap();
    assert!(h.pending().is_empty());
    h.save(&path).unwrap();
    let mut h = History::load(&path).unwrap();
    let log = format!(
        "{HEADER}{}{}{}{}{}",
        change(ID, 5, "PlayerLeft", 3),
        change(ID, 3, "PlayerLeft", 2),
        change(ID, 6, "PlayerJoined", 2),
        end(DEF, "Lin", "Complete"),
        end(ID, "Ada", "Complete")
    );
    fs::write(root.path().join("Game.log"), log).unwrap();
    h.scan(root.path(), "Ada", |_, _| true).unwrap();
    let batch = h.pending();
    assert_eq!(batch.len(), 1);
    assert_eq!(batch[0].mission, ID);
    assert_eq!(batch[0].participant_count, Some(2));
    fs::write(dir.join("b.log"), change(ID, 1, "PlayerJoined", 6)).unwrap();
    h.scan(root.path(), "Ada", |_, _| true).unwrap();
    h.acknowledge(&batch);
    assert_eq!(h.pending()[0].participant_count, Some(3));
}

#[test]
fn replays_legacy_cursors_once_and_counts_a_received_owner_until_departure() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("cache.json");
    let log = root.path().join("Game.log");
    let share =
        format!("<MissionShared> Received share push message: ownerId[2] - missionId[{ID}]\n");
    fs::write(
        &log,
        format!(
            "{HEADER}{share}{}{}",
            change(ID, 1, "PlayerJoined", 2),
            end(ID, "Ada", "Complete")
        ),
    )
    .unwrap();
    let mut h = History::default();
    h.scan(root.path(), "Ada", |_, _| true).unwrap();
    h.acknowledge(&h.pending());
    let mut old = serde_json::to_value(&h).unwrap();
    old.as_object_mut().unwrap().remove("indexed_participants");
    old.as_object_mut().unwrap().remove("rosters");
    old["events"][ID]
        .as_object_mut()
        .unwrap()
        .remove("participant_count");
    storage::write_json(&path, &old).unwrap();
    let mut h = History::load(&path).unwrap();
    h.scan(root.path(), "Ada", |_, _| true).unwrap();
    assert_eq!(h.pending()[0].participant_count, Some(2));
    assert!(h.pending()[0].shared);
    h.acknowledge(&h.pending());
    h.save(&path).unwrap();
    let mut h = History::load(&path).unwrap();
    h.scan(root.path(), "Ada", |_, _| true).unwrap();
    assert!(h.pending().is_empty());
    assert!(!h.dirty);
    File::options()
        .append(true)
        .open(&log)
        .unwrap()
        .write_all(change(ID, 2, "PlayerLeft", 2).as_bytes())
        .unwrap();
    h.scan(root.path(), "Ada", |_, _| true).unwrap();
    assert_eq!(h.pending()[0].participant_count, Some(1));
}
const DEF: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
const HEADER: &str = "BackupNameAttachment=\" Build(1234)\"\n<time> Branch: sc-alpha-5.0.0\n";
fn login(name: &str) -> String {
    format!(
        "<time> [Notice] <AccountLoginCharacterStatus_Character> Character: createdAt 1 - name {name} - state STATE_CURRENT\n"
    )
}

#[test]
fn recovers_an_empty_legacy_index_from_the_only_local_character() {
    let root = tempfile::tempdir().unwrap();
    let log = root.path().join("Game.log");
    let path = root.path().join("cache.json");
    fs::write(
        &log,
        format!(
            "{HEADER}{}{}{}",
            login("Ada"),
            end(ID, "ADA", "Complete"),
            end(DEF, "Lin", "Complete")
        ),
    )
    .unwrap();
    let mut h = History::default();
    h.scan(root.path(), "Other", |_, _| true).unwrap();
    let mut legacy = serde_json::to_value(&h).unwrap();
    for key in [
        "indexed_characters",
        "characters",
        "inferred",
        "saw_mission",
    ] {
        legacy.as_object_mut().unwrap().remove(key);
    }
    legacy["events"] = serde_json::json!({});
    legacy["pending"] = serde_json::json!([]);
    storage::write_json(&path, &legacy).unwrap();
    let mut h = History::load(&path).unwrap();
    h.scan(root.path(), "Other", |_, _| true).unwrap();
    assert!(h.using_character());
    assert_eq!(h.pending().len(), 1);
    assert_eq!(h.pending()[0].mission, ID);
    h.acknowledge(&h.pending());
    h.save(&path).unwrap();
    let mut h = History::load(&path).unwrap();
    h.scan(root.path(), "Other", |_, _| true).unwrap();
    assert!(h.pending().is_empty());
    File::options()
        .append(true)
        .open(&log)
        .unwrap()
        .write_all(end(DEF, "Ada", "Complete").as_bytes())
        .unwrap();
    h.scan(root.path(), "Other", |_, _| true).unwrap();
    assert_eq!(h.pending()[0].mission, DEF);
}

#[test]
fn waits_for_all_files_and_blocks_ambiguous_fallback_but_keeps_exact_handle() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("logbackups");
    fs::create_dir(&dir).unwrap();
    fs::write(
        dir.join("a.log"),
        format!("{HEADER}{}{}", login("Ada"), end(ID, "Ada", "Complete")),
    )
    .unwrap();
    fs::write(
        root.path().join("Game.log"),
        format!("{HEADER}{}{}", login("Lin"), end(DEF, "Lin", "Complete")),
    )
    .unwrap();
    let mut h = History::default();
    h.scan(root.path(), "Unrelated", |_, _| true).unwrap();
    assert!(h.ambiguous_character());
    assert!(h.pending().is_empty());
    let mut direct = History::default();
    direct.scan(root.path(), "Lin", |_, _| true).unwrap();
    assert!(!direct.ambiguous_character());
    assert_eq!(direct.pending().len(), 1);
    assert_eq!(direct.pending()[0].mission, DEF);
}

#[test]
fn another_login_blocks_retry_of_an_inferred_mission() {
    let root = tempfile::tempdir().unwrap();
    let log = root.path().join("Game.log");
    fs::write(
        &log,
        format!("{HEADER}{}{}", login("Ada"), end(ID, "Ada", "Complete")),
    )
    .unwrap();
    let mut h = History::default();
    h.scan(root.path(), "Lin", |_, _| true).unwrap();
    assert_eq!(h.pending().len(), 1);
    File::options()
        .append(true)
        .open(&log)
        .unwrap()
        .write_all(format!("{}{}", login("Lin"), end(DEF, "Lin", "Complete")).as_bytes())
        .unwrap();
    h.scan(root.path(), "Lin", |_, _| true).unwrap();
    h.requeue();
    assert_eq!(h.pending().len(), 1);
    assert_eq!(h.pending()[0].mission, DEF);
}

#[test]
fn a_player_name_alone_does_not_identify_the_scanner() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("Game.log"),
        format!("{HEADER}{}", end(ID, "Ada", "Complete")),
    )
    .unwrap();
    let mut h = History::default();
    h.scan(root.path(), "Other", |_, _| true).unwrap();
    assert!(h.saw_mission());
    assert!(h.pending().is_empty());
}

fn end(id: &str, player: &str, result: &str) -> String {
    format!(
        "<2026-01-01T10:00:00.000Z> [Notice] <EndMission> Ending mission for player. MissionId[{id}] Player[{player}] PlayerId[1] CompletionType[{result}] Reason[Mission Ended]\n"
    )
}
#[test]
fn catches_up_all_archives_deduplicates_and_isolates_accounts() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("logbackups");
    fs::create_dir(&dir).unwrap();
    for n in 0..12 {
        let id = format!("{n:08}-2222-3333-4444-555555555555");
        fs::write(
            dir.join(format!("{n}.log")),
            format!(
                "{HEADER}missionId [{id}], contract [Modifié], contractDefinitionId[{DEF}]\n{}",
                end(&id, "Ada", "Complete")
            ),
        )
        .unwrap();
    }
    let log = root.path().join("Game.log");
    fs::write(
        &log,
        format!(
            "{HEADER}{}{}",
            end(ID, "Lin", "Complete"),
            end(DEF, "Ada", "Fail")
        ),
    )
    .unwrap();
    let mut h = History::default();
    let path = root.path().join("cache.json");
    h.scan(root.path(), "ada", |_, _| true).unwrap();
    assert_eq!(h.pending().len(), 13);
    assert_eq!(
        h.pending()
            .iter()
            .filter(|e| e.definition.as_deref() == Some(DEF))
            .count(),
        12
    );
    h.save(&path).unwrap();
    let mut h = History::load(&path).unwrap();
    h.acknowledge(&h.pending());
    fs::rename(&log, dir.join("old.log")).unwrap();
    fs::write(
        &log,
        format!("{HEADER}{}", end(ID, "Ada", "Abandon").trim_end()),
    )
    .unwrap();
    h.scan(root.path(), "Ada", |_, _| true).unwrap();
    assert!(h.pending().is_empty());
    File::options()
        .append(true)
        .open(&log)
        .unwrap()
        .write_all(b"\n")
        .unwrap();
    h.scan(root.path(), "Ada", |_, _| true).unwrap();
    let batch = h.pending();
    assert_eq!(batch.len(), 1);
    assert_eq!(batch[0].version, "5.0.0-LIVE.1234");
    assert_eq!(batch[0].outcome, "abandon");
    h.acknowledge(&batch);
    fs::write(&log,format!("{HEADER}<MissionShared> missionId[{ID}]\nmissionId [{ID}], contractDefinitionId[{DEF}]\n")).unwrap();
    h.scan(root.path(), "Ada", |_, _| true).unwrap();
    assert!(h.pending()[0].shared);
    assert_eq!(h.pending()[0].definition.as_deref(), Some(DEF));
}
