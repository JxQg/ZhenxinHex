//! 重复战报只补证据，调用方负责保存冲突、限制重试次数和审核评分变更。
use std::collections::{HashMap, HashSet};
use zhenxin_core::{
    valid_capture_account, FieldQuality, IngestParticipant, MatchIngestPayload, COLLECTOR_VERSION,
};

#[derive(Debug, PartialEq)]
pub enum MergeResult {
    Unchanged,
    Enriched(MatchIngestPayload),
    ScoringChange(MatchIngestPayload),
    Conflict(String),
}

pub fn needs_backfill(game: &MatchIngestPayload) -> bool {
    let kiwi = game.game_mode.eq_ignore_ascii_case("KIWI") || game.queue_id == 3270;
    // 旧版只在整场没有强化时重采。V2 已尝试获取的可选字段（包括
    // 控制、护盾和空强化槽）可能永远没有，不能据此反复拉取。
    if game.collector_version < COLLECTOR_VERSION
        && (kiwi || game.game_mode.eq_ignore_ascii_case("CHERRY") || game.queue_id == 1700)
        && !game.participants.is_empty()
        && !game
            .participants
            .iter()
            .any(|p| p.augments.iter().any(|&id| id > 0))
    {
        return true;
    }
    game.game_mode.eq_ignore_ascii_case("KIWI")
        && game.queue_id == 3270
        && game.map_id == 12
        && game.game_duration >= 420
        && game.participants.len() == 10
        && game
            .participants
            .iter()
            .filter(|p| p.team_id == 100)
            .count()
            == 5
        && game
            .participants
            .iter()
            .filter(|p| p.team_id == 200)
            .count()
            == 5
        && !game
            .participants
            .iter()
            .any(|p| p.capture.early_surrender.available() && p.early_surrender)
        && (game.game_type.is_empty() || game.game_type.eq_ignore_ascii_case("CUSTOM_GAME"))
        && (game.game_type.is_empty()
            || game.participants.iter().any(|p| {
                let c = &p.capture;
                p.puuid.is_empty()
                    || ambiguous_zeroes(p)
                    || [
                        c.win,
                        c.early_surrender,
                        c.kills,
                        c.deaths,
                        c.assists,
                        c.gold_earned,
                        c.total_damage_to_champions,
                        c.total_damage_taken,
                        c.damage_to_turrets,
                    ]
                    .contains(&FieldQuality::Missing)
            }))
}

/// 只检查上报结构，不替代资格判定。证据不完整、不支持的模式和
/// 胜负不一致的对局仍可留档审核。
pub(crate) fn validate_report(game: &MatchIngestPayload) -> Result<(), &'static str> {
    if !(1..=32).contains(&game.platform_id.len())
        || !game
            .platform_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        || game.game_id <= 0
        || game.game_creation_ms <= 0
        || !(1..=86_400).contains(&game.game_duration)
    {
        return Err("战报平台、ID、时间或时长无效");
    }
    if !(1..=32).contains(&game.participants.len()) {
        return Err("战报参赛人数无效");
    }
    let (mut seats, mut accounts) = (HashSet::new(), HashSet::new());
    for p in &game.participants {
        if p.participant_id <= 0 || !seats.insert(p.participant_id) {
            return Err("参赛槽位无效或重复");
        }
        if !p.puuid.is_empty() && (!valid_capture_account(&p.puuid) || !accounts.insert(&p.puuid)) {
            return Err("参赛账号无效或重复");
        }
        let c = &p.capture;
        if (p.early_surrender && !c.early_surrender.available())
            || [
                (c.kills, p.kills),
                (c.deaths, p.deaths),
                (c.assists, p.assists),
                (c.gold_earned, p.gold_earned),
                (c.total_damage_to_champions, p.total_damage_to_champions),
                (c.total_damage_taken, p.total_damage_taken),
                (c.damage_to_turrets, p.damage_to_turrets),
                (c.total_heal, p.total_heal),
                (c.total_minions_killed, p.total_minions_killed),
                (c.neutral_minions_killed, p.neutral_minions_killed),
            ]
            .into_iter()
            .any(|(quality, value)| quality.available() && value < 0)
            || [
                c.total_heals_on_teammates,
                c.total_damage_shielded_on_teammates,
                c.time_ccing_others,
                c.total_time_crowd_control_dealt,
            ]
            .into_iter()
            .flatten()
            .any(|value| value < 0)
        {
            return Err("战报统计与采集证据不一致");
        }
    }
    Ok(())
}

pub fn merge(existing: &MatchIngestPayload, incoming: &MatchIngestPayload) -> MergeResult {
    if let Err(reason) = validate_report(incoming) {
        return MergeResult::Conflict(reason.into());
    }
    if existing == incoming {
        return MergeResult::Unchanged;
    }
    match try_merge(existing, incoming) {
        Err(reason) => MergeResult::Conflict(reason),
        Ok((game, true)) => MergeResult::ScoringChange(game),
        Ok((game, false)) if &game == existing => MergeResult::Unchanged,
        Ok((game, false)) => MergeResult::Enriched(game),
    }
}

fn try_merge(
    old: &MatchIngestPayload,
    new: &MatchIngestPayload,
) -> Result<(MatchIngestPayload, bool), String> {
    if old.game_id != new.game_id
        || !old.platform_id.eq_ignore_ascii_case(&new.platform_id)
        || old.game_creation_ms != new.game_creation_ms
        || old.game_duration != new.game_duration
        || !old.game_mode.eq_ignore_ascii_case(&new.game_mode)
        || old.queue_id != new.queue_id
        || old.map_id != new.map_id
        || (!old.game_type.is_empty()
            && !new.game_type.is_empty()
            && !old.game_type.eq_ignore_ascii_case(&new.game_type))
    {
        return Err("对局标识、时间或模式冲突".into());
    }
    let mut slots: HashMap<_, _> = new
        .participants
        .iter()
        .map(|p| (p.participant_id, p))
        .collect();
    if slots.len() != old.participants.len() {
        return Err("参赛人数不一致".into());
    }

    let mut game = old.clone();
    let mut scoring = old.game_type.is_empty() && !new.game_type.is_empty();
    if scoring {
        game.game_type.clone_from(&new.game_type);
    }
    game.collector_version = old.collector_version.max(new.collector_version);
    for p in &mut game.participants {
        let src = slots.remove(&p.participant_id).ok_or("参赛槽位不一致")?;
        let was_ambiguous = ambiguous_zeroes(p);
        scoring |= merge_player(p, src)
            .map_err(|field| format!("槽位 {}：{field} 冲突", p.participant_id))?;
        scoring |= was_ambiguous && !ambiguous_zeroes(p);
    }
    validate_report(&game)?;
    let mut blue_win = None;
    for p in &game.participants {
        // 两份不完整的战报可能单独看都没冲突，拼起来却出现同队胜负不一。
        if game.game_mode.eq_ignore_ascii_case("KIWI")
            && p.capture.win.available()
            && matches!(p.team_id, 100 | 200)
        {
            let implied = p.win == (p.team_id == 100);
            if blue_win.replace(implied).is_some_and(|win| win != implied) {
                return Err("队伍胜负不一致".into());
            }
        }
    }
    Ok((game, scoring))
}

// 资格判定会降级全零且未核实的老记录。即使数字未变，最后一项
// 证据补全后也会重新启用贡献分，必须经试算发布。
fn ambiguous_zeroes(p: &IngestParticipant) -> bool {
    let c = &p.capture;
    c.critical_available()
        && [
            p.kills,
            p.deaths,
            p.assists,
            p.gold_earned,
            p.total_damage_to_champions,
            p.total_damage_taken,
        ]
        .into_iter()
        .all(|v| v == 0)
        && [
            c.kills,
            c.deaths,
            c.assists,
            c.gold_earned,
            c.total_damage_to_champions,
            c.total_damage_taken,
        ]
        .contains(&FieldQuality::LegacyReported)
}

/// 只有补齐缺失值才改变可用性。同值的来源升级只更新证据；有可用
/// 证据时不能按单项数字猜测旧值是不是占位符，差异留给人工审核。
fn merge_field<T: Copy + Eq>(
    value: &mut T,
    quality: &mut FieldQuality,
    incoming: T,
    source: FieldQuality,
) -> Result<bool, ()> {
    use FieldQuality::*;
    match (*quality, source) {
        (Conflict, _) | (_, Conflict) => Err(()),
        (_, Missing) | (Missing, LegacyReported) => Ok(false),
        (Missing, Verified) => {
            *value = incoming;
            *quality = Verified;
            Ok(true)
        }
        _ if *value != incoming => Err(()),
        _ => {
            if source == Verified {
                *quality = Verified;
            }
            Ok(false)
        }
    }
}

fn merge_player(p: &mut IngestParticipant, src: &IngestParticipant) -> Result<bool, &'static str> {
    if p.team_id != src.team_id || p.champion_id != src.champion_id {
        return Err("队伍或英雄");
    }
    let mut scoring = false;
    if !src.puuid.is_empty() {
        if p.puuid.is_empty() {
            p.puuid.clone_from(&src.puuid);
            scoring = true;
        } else if p.puuid != src.puuid {
            return Err("账号");
        }
    }
    let platform = src.platform_id.trim();
    if !platform.is_empty() {
        if p.platform_id.trim().is_empty() {
            p.platform_id = platform.into();
        } else if !p.platform_id.trim().eq_ignore_ascii_case(platform) {
            return Err("所属平台");
        }
    }
    if !src.puuid.is_empty()
        && !src.game_name.is_empty()
        && (p.game_name.is_empty() || p.game_name == src.game_name)
    {
        if p.game_name.is_empty() {
            p.game_name.clone_from(&src.game_name);
        }
        if p.tag_line.is_empty() {
            p.tag_line.clone_from(&src.tag_line);
        }
    }
    // 旧版的全零关键统计已不参与个人计分；遇到明确的非零证据时，
    // 剩余的旧占位符不能因为一项补全就被一并视作真实零。
    if ambiguous_zeroes(p)
        && [
            (src.capture.kills, src.kills),
            (src.capture.deaths, src.deaths),
            (src.capture.assists, src.assists),
            (src.capture.gold_earned, src.gold_earned),
            (
                src.capture.total_damage_to_champions,
                src.total_damage_to_champions,
            ),
            (src.capture.total_damage_taken, src.total_damage_taken),
        ]
        .into_iter()
        .any(|(q, value)| q == FieldQuality::Verified && value > 0)
    {
        let c = &mut p.capture;
        for q in [
            &mut c.kills,
            &mut c.deaths,
            &mut c.assists,
            &mut c.gold_earned,
            &mut c.total_damage_to_champions,
            &mut c.total_damage_taken,
        ] {
            if *q == FieldQuality::LegacyReported {
                *q = FieldQuality::Missing;
            }
        }
    }
    macro_rules! stats {
        ($affects_rating:literal; $($field:ident),+) => {$(
            let filled = merge_field(&mut p.$field, &mut p.capture.$field,
                src.$field, src.capture.$field).map_err(|_| stringify!($field))?;
            if $affects_rating {
                scoring |= filled;
            }
        )+};
    }
    stats!(true; win, early_surrender, kills, deaths, assists, gold_earned,
        total_damage_to_champions, total_damage_taken, damage_to_turrets);
    stats!(false; total_heal, total_minions_killed, neutral_minions_killed);
    let (a, b) = (&mut p.capture, &src.capture);
    for (target, incoming) in [
        (&mut a.total_heals_on_teammates, b.total_heals_on_teammates),
        (
            &mut a.total_damage_shielded_on_teammates,
            b.total_damage_shielded_on_teammates,
        ),
        (&mut a.time_ccing_others, b.time_ccing_others),
        (
            &mut a.total_time_crowd_control_dealt,
            b.total_time_crowd_control_dealt,
        ),
    ] {
        if let Some(value) = incoming {
            if target.is_some_and(|v| v != value) {
                return Err("队友治疗、护盾或控制统计");
            }
            *target = Some(value);
        }
    }
    // 沿用旧版展示字段的缺槽补齐语义，特别是不同时间抓取的英雄等级。
    for (target, incoming) in [
        (&mut p.champ_level, src.champ_level),
        (&mut p.spell1_id, src.spell1_id),
        (&mut p.spell2_id, src.spell2_id),
    ]
    .into_iter()
    .chain(p.items.iter_mut().zip(src.items))
    .chain(p.augments.iter_mut().zip(src.augments))
    {
        if *target <= 0 && incoming > 0 {
            *target = incoming;
        }
    }
    Ok(scoring)
}

#[cfg(test)]
mod tests {
    use super::*;
    use FieldQuality::{Conflict, LegacyReported, Missing, Verified};

    fn game() -> MatchIngestPayload {
        MatchIngestPayload {
            platform_id: "CN".into(),
            game_id: 101,
            game_creation_ms: 1000,
            game_duration: 900,
            game_mode: "KIWI".into(),
            game_type: "CUSTOM_GAME".into(),
            map_id: 12,
            queue_id: 3270,
            participants: (1..=10)
                .map(|i| IngestParticipant {
                    participant_id: i,
                    puuid: format!("p{i}"),
                    team_id: if i <= 5 { 100 } else { 200 },
                    champion_id: i,
                    win: i <= 5,
                    kills: i,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn display_slots_backfill_by_participant_and_never_replace_level() {
        let mut old = game();
        old.participants[0].champ_level = 17;
        assert!(needs_backfill(&old));
        let mut fresh = old.clone();
        fresh.participants[0].champ_level = 18;
        fresh.participants[0].augments = [1, 2, 3, 0, 0, 0];
        fresh.participants[1].champ_level = 16;
        fresh.participants[1].items[1] = 8;
        fresh.participants.reverse();
        let MergeResult::Enriched(first) = merge(&old, &fresh) else {
            panic!()
        };
        assert_eq!(first.participants[0].champ_level, 17);
        assert_eq!(first.participants[1].champ_level, 16);
        assert_eq!(first.participants[1].items[1], 8);
        assert!(!needs_backfill(&first));
        fresh.participants[9].augments = [0, 2, 3, 4, 0, 0];
        let MergeResult::Enriched(second) = merge(&first, &fresh) else {
            panic!()
        };
        assert_eq!(second.participants[0].augments, [1, 2, 3, 4, 0, 0]);
        assert_eq!(merge(&second, &fresh), MergeResult::Unchanged);
    }

    #[test]
    fn optional_and_same_value_evidence_upgrades_do_not_require_replay() {
        let old = game();
        let mut fresh = old.clone();
        fresh.collector_version = 2;
        let c = &mut fresh.participants[0].capture;
        c.total_heals_on_teammates = Some(0);
        c.total_damage_shielded_on_teammates = Some(45);
        c.time_ccing_others = Some(8);
        c.total_time_crowd_control_dealt = Some(123);
        c.kills = Verified;
        let MergeResult::Enriched(result) = merge(&old, &fresh) else {
            panic!()
        };
        assert_eq!(result, fresh);
        assert!(!needs_backfill(&result));
        assert_eq!(merge(&result, &old), MergeResult::Unchanged);
        fresh.participants[0].capture.time_ccing_others = Some(0);
        assert!(matches!(merge(&result, &fresh), MergeResult::Conflict(_)));
    }

    #[test]
    fn display_identity_is_only_filled_from_the_same_account_and_name() {
        let mut old = game();
        old.participants[1].game_name = "Old name".into();
        old.participants[0].platform_id = "HN1".into();
        let mut new = old.clone();
        new.participants[0].platform_id = "hn1".into();
        new.participants[0].game_name = "New name".into();
        new.participants[0].tag_line = "A".into();
        new.participants[1].game_name = "Different name".into();
        new.participants[1].tag_line = "B".into();
        new.participants[2].puuid.clear();
        new.participants[2].game_name = "Unknown account".into();
        let MergeResult::Enriched(result) = merge(&old, &new) else {
            panic!()
        };
        assert_eq!(result.participants[0].platform_id, "HN1");
        assert_eq!(result.participants[0].game_name, "New name");
        assert_eq!(result.participants[0].tag_line, "A");
        assert_eq!(result.participants[1].game_name, "Old name");
        assert!(result.participants[1].tag_line.is_empty());
        assert!(result.participants[2].game_name.is_empty());
    }

    #[test]
    fn legacy_zeroes_becoming_explicit_can_restore_personal_scoring() {
        let mut old = game();
        old.participants[0].kills = 0;
        old.participants[0].augments[0] = 42;
        assert!(needs_backfill(&old));
        let mut new = old.clone();
        let c = &mut new.participants[0].capture;
        c.kills = Verified;
        c.deaths = Verified;
        c.assists = Verified;
        c.gold_earned = Verified;
        c.total_damage_to_champions = Verified;
        c.total_damage_taken = Verified;
        assert_eq!(merge(&old, &new), MergeResult::ScoringChange(new.clone()));
        assert!(!needs_backfill(&new));
    }

    #[test]
    fn partial_repair_of_legacy_all_zeroes_does_not_promote_placeholders() {
        let mut old = game();
        old.participants[0].kills = 0;
        let mut incoming = old.clone();
        let p = &mut incoming.participants[0];
        p.gold_earned = 5000;
        p.capture.gold_earned = Verified;
        p.capture.kills = Verified;
        let MergeResult::ScoringChange(repair) = merge(&old, &incoming) else {
            panic!()
        };
        let p = &repair.participants[0];
        assert_eq!(p.gold_earned, 5000);
        assert_eq!(p.capture.kills, Verified);
        assert_eq!(p.capture.deaths, Missing);
        assert!(!p.capture.critical_available());
        assert!(needs_backfill(&repair));
        assert_eq!(merge(&repair, &incoming), MergeResult::Unchanged);
    }

    #[test]
    fn invalid_wire_reports_do_not_bypass_validation_when_repeated() {
        let changes: &[fn(&mut MatchIngestPayload)] = &[
            |g| g.platform_id = "wrong:id".into(),
            |g| g.participants.clear(),
            |g| g.participants[0].participant_id = 0,
            |g| g.participants[0].puuid = "p2".into(),
            |g| g.participants[0].puuid = " p1".into(),
            |g| g.participants[0].kills = -1,
            |g| g.participants[0].capture.total_heals_on_teammates = Some(-1),
            |g| {
                g.participants[0].early_surrender = true;
                g.participants[0].capture.early_surrender = Missing;
            },
        ];
        for change in changes {
            let mut report = game();
            change(&mut report);
            assert!(validate_report(&report).is_err());
            assert!(matches!(merge(&report, &report), MergeResult::Conflict(_)));
        }
        let mut report = game();
        report.participants[0].puuid.clear();
        report.participants[1].puuid.clear();
        report.participants[1].capture.kills = Missing;
        report.participants[2].capture.deaths = Conflict;
        report.participants[2].deaths = -1;
        assert!(validate_report(&report).is_ok());
        assert_eq!(merge(&report, &report), MergeResult::Unchanged);
    }

    #[test]
    fn missing_to_verified_including_zero_requires_replay_not_reverse() {
        let mut old = game();
        old.collector_version = 2;
        old.participants[0].capture.damage_to_turrets = Missing;
        assert!(needs_backfill(&old));
        let mut new = old.clone();
        new.participants[0].capture.damage_to_turrets = LegacyReported;
        assert_eq!(merge(&old, &new), MergeResult::Unchanged);
        new.participants[0].capture.damage_to_turrets = Verified;
        assert_eq!(merge(&old, &new), MergeResult::ScoringChange(new.clone()));
        assert_eq!(merge(&new, &old), MergeResult::Unchanged);
        assert!(!needs_backfill(&new));
        old.participants[1].capture.kills = Missing;
        old.participants[1].kills = 0;
        new.participants[1].capture.kills = Verified;
        assert_eq!(merge(&old, &new), MergeResult::ScoringChange(new.clone()));
        assert_eq!(merge(&new, &old), MergeResult::Unchanged);
    }

    #[test]
    fn partial_identity_and_result_require_review_and_combined_consistency() {
        let mut old = game();
        let mut new = old.clone();
        old.game_type.clear();
        old.participants[0].puuid.clear();
        old.participants[0].capture.win = Missing;
        old.participants[0].win = false;
        new.participants[0].capture.win = Verified;
        assert_eq!(merge(&old, &new), MergeResult::ScoringChange(new.clone()));
        new.participants[0].win = false;
        assert!(matches!(merge(&old, &new), MergeResult::Conflict(_)));
        new.participants[0].win = true;
        new.participants[0].puuid = "p2".into();
        new.participants[1].puuid.clear();
        assert!(matches!(merge(&old, &new), MergeResult::Conflict(_)));
    }

    #[test]
    fn conflicts_are_atomic_and_do_not_disclose_account_values() {
        let mut old = game();
        old.participants[0].capture.kills = Verified;
        let cases: &[fn(&mut MatchIngestPayload)] = &[
            |g| g.platform_id = "other".into(),
            |g| g.game_id += 1,
            |g| g.queue_id = 2400,
            |g| g.game_type = "MATCHED_GAME".into(),
            |g| g.game_creation_ms += 1,
            |g| g.game_duration += 1,
            |g| g.map_id += 1,
            |g| g.game_mode = "CHERRY".into(),
            |g| {
                g.participants.pop();
            },
            |g| g.participants[0].participant_id = 2,
            |g| g.participants[0].participant_id = 15,
            |g| g.participants[0].puuid = "different-account".into(),
            |g| g.participants[0].team_id = 200,
            |g| g.participants[0].win = false,
            |g| g.participants[0].early_surrender = true,
            |g| g.participants[0].champion_id = 42,
            |g| g.participants[0].kills = 0,
            |g| g.participants[0].capture.deaths = Conflict,
            |g| g.participants[0].damage_to_turrets = 42,
        ];
        for change in cases {
            let mut new = old.clone();
            new.participants[1].augments[0] = 88;
            change(&mut new);
            let MergeResult::Conflict(reason) = merge(&old, &new) else {
                panic!()
            };
            assert!(!reason.contains("different-account"));
            assert_eq!(old.participants[1].augments[0], 0);
        }
    }

    #[test]
    fn backfill_only_actionable_cases() {
        let mut g = game();
        g.game_mode = "CLASSIC".into();
        g.queue_id = 0;
        assert!(!needs_backfill(&g));
        g.game_mode = "CHERRY".into();
        assert!(needs_backfill(&g));
        g.collector_version = 2;
        assert!(!needs_backfill(&g));
        g.game_mode = "KIWI".into();
        g.queue_id = 3270;
        assert!(!needs_backfill(&g));
        g.participants[0].capture.win = Missing;
        assert!(needs_backfill(&g));
        g.game_duration = 419;
        assert!(!needs_backfill(&g));
        g.game_duration = 420;
        g.participants[0].early_surrender = true;
        assert!(!needs_backfill(&g));
        g.participants[0].early_surrender = false;
        g.participants[0].team_id = 200;
        assert!(!needs_backfill(&g));
        g.participants[0].team_id = 100;
        g.queue_id = 2400;
        assert!(!needs_backfill(&g));
    }
}
