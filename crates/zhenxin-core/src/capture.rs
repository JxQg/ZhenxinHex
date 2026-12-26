//! 战报采集证据。版本号表示采集器能力，不能代替逐字段质量判断。
use serde::{Deserialize, Serialize};

pub const COLLECTOR_VERSION: u32 = 2;

/// Validates stable account identifiers without trimming or guessing identities.
pub fn valid_capture_account(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 160
        && !id.contains(':')
        && !id.chars().all(|c| matches!(c, '0' | '-'))
        && !id.chars().any(|c| c.is_whitespace() || c.is_control())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldQuality {
    Verified,
    LegacyReported,
    #[default]
    Missing,
    Conflict,
}

impl FieldQuality {
    pub fn available(self) -> bool {
        matches!(self, Self::Verified | Self::LegacyReported)
    }
}

/// 没有 `capture` 的历史战报使用 `Default`；一旦有采集对象，其中
/// 未声明来源的字段按 Missing 处理，不能靠数值占位符判断是否可用。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default = "CaptureInfo::missing")]
pub struct CaptureInfo {
    pub win: FieldQuality,
    pub early_surrender: FieldQuality,
    pub kills: FieldQuality,
    pub deaths: FieldQuality,
    pub assists: FieldQuality,
    pub gold_earned: FieldQuality,
    pub total_damage_to_champions: FieldQuality,
    pub total_damage_taken: FieldQuality,
    pub damage_to_turrets: FieldQuality,
    pub total_heal: FieldQuality,
    pub total_minions_killed: FieldQuality,
    pub neutral_minions_killed: FieldQuality,
    // 分别保存 LCU 的有效原值，None 表示没有可用证据。两种控制指标不能相加或互换。
    pub total_heals_on_teammates: Option<i32>,
    pub total_damage_shielded_on_teammates: Option<i32>,
    #[serde(rename = "timeCCingOthers")]
    pub time_ccing_others: Option<i32>,
    pub total_time_crowd_control_dealt: Option<i32>,
}

impl Default for CaptureInfo {
    fn default() -> Self {
        Self::with_quality(FieldQuality::LegacyReported)
    }
}

impl CaptureInfo {
    pub fn missing() -> Self {
        Self::with_quality(FieldQuality::Missing)
    }

    fn with_quality(q: FieldQuality) -> Self {
        Self {
            win: q,
            early_surrender: q,
            kills: q,
            deaths: q,
            assists: q,
            gold_earned: q,
            total_damage_to_champions: q,
            total_damage_taken: q,
            damage_to_turrets: q,
            total_heal: q,
            total_minions_killed: q,
            neutral_minions_killed: q,
            total_heals_on_teammates: None,
            total_damage_shielded_on_teammates: None,
            time_ccing_others: None,
            total_time_crowd_control_dealt: None,
        }
    }

    pub fn critical_available(&self) -> bool {
        [
            self.kills,
            self.deaths,
            self.assists,
            self.gold_earned,
            self.total_damage_to_champions,
            self.total_damage_taken,
        ]
        .into_iter()
        .all(FieldQuality::available)
    }

    pub fn turrets_available(&self) -> bool {
        self.damage_to_turrets.available()
    }

    pub fn outcome_available(&self) -> bool {
        self.win.available() && self.early_surrender.available()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_is_not_normalized_into_another_identity() {
        for id in [
            "",
            "0-00",
            " a",
            "a\u{3000}b",
            "a\0b",
            "guest:a",
            &"x".repeat(161),
        ] {
            assert!(!valid_capture_account(id));
        }
        assert!(valid_capture_account("a-b_0"));
    }

    #[test]
    fn legacy_has_no_invented_protection_stats() {
        let c = CaptureInfo::default();
        assert!(c.critical_available() && c.turrets_available() && c.outcome_available());
        assert_eq!(c.win, FieldQuality::LegacyReported);
        assert_eq!(c.total_heals_on_teammates, None);
        assert_eq!(c.total_damage_shielded_on_teammates, None);
        assert_eq!(c.time_ccing_others, None);
        assert_eq!(c.total_time_crowd_control_dealt, None);
    }

    #[test]
    fn independent_quality_gates() {
        let mut c = CaptureInfo {
            damage_to_turrets: FieldQuality::Missing,
            ..Default::default()
        };
        assert!(!c.turrets_available() && c.critical_available());
        c.assists = FieldQuality::Conflict;
        assert!(!c.critical_available() && c.outcome_available());
        c.win = FieldQuality::Missing;
        assert!(!c.outcome_available());
        c.win = FieldQuality::Verified;
        c.early_surrender = FieldQuality::Conflict;
        assert!(!c.outcome_available());
    }
}
