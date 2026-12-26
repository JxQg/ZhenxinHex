use crate::legacy_v1::predict_win_prob;
use std::collections::{HashMap, HashSet};
use zhenxin_core::{BalanceConstraints, BalanceMember, TeamPlan, TeamSummary};

#[derive(Debug, PartialEq, thiserror::Error)]
pub enum BalanceError {
    #[error("人数必须为 2 到 10 之间的偶数")]
    InvalidCount,
    #[error("成员 ID 重复：{0}")]
    Duplicate(String),
    #[error("约束引用了不存在的成员：{0}")]
    Unknown(String),
    #[error("同一成员不能同时锁定蓝红两方")]
    BothSides,
    #[error("不能同时要求同队和拆开，或拆开同一人")]
    Conflict,
    #[error("单方锁定人数超过队伍容量")]
    Capacity,
    #[error("没有满足全部约束的分队方案")]
    NoSolution,
    #[error("评分无效或总分超出范围")]
    InvalidScore,
}

fn summary(members: Vec<BalanceMember>) -> Result<TeamSummary, BalanceError> {
    let total_score: i32 = members
        .iter()
        .map(|m| i64::from(m.score))
        .sum::<i64>()
        .try_into()
        .map_err(|_| BalanceError::InvalidScore)?;
    let mean_score = total_score as f64 / members.len() as f64;
    let variance = members
        .iter()
        .map(|m| (m.score as f64 - mean_score).powi(2))
        .sum::<f64>()
        / members.len() as f64;
    Ok(TeamSummary {
        members,
        total_score,
        mean_score,
        spread: variance.sqrt(),
    })
}

fn skills(team: &TeamSummary) -> Vec<(f64, f64)> {
    team.members.iter().map(|m| (m.mu, m.sigma)).collect()
}

pub fn balance_teams(
    members: &[BalanceMember],
    constraints: &BalanceConstraints,
) -> Result<Vec<TeamPlan>, BalanceError> {
    let n = members.len();
    if !(2..=10).contains(&n) || (n & 1) != 0 {
        return Err(BalanceError::InvalidCount);
    }
    let mut bits = HashMap::new();
    for (i, m) in members.iter().enumerate() {
        if !m.mu.is_finite() || !m.sigma.is_finite() || m.sigma < 0.0 {
            return Err(BalanceError::InvalidScore);
        }
        if bits.insert(m.id.as_str(), 1_u32 << i).is_some() {
            return Err(BalanceError::Duplicate(m.id.clone()));
        }
    }
    let bit = |id: &str| {
        bits.get(id)
            .copied()
            .ok_or_else(|| BalanceError::Unknown(id.to_owned()))
    };
    let locks = |ids: &[String]| {
        ids.iter()
            .try_fold(0_u32, |mask, id| bit(id).map(|v| mask | v))
    };
    let blue = locks(&constraints.locked_blue)?;
    let red = locks(&constraints.locked_red)?;
    if blue & red != 0 {
        return Err(BalanceError::BothSides);
    }
    if blue.count_ones().max(red.count_ones()) as usize > n / 2 {
        return Err(BalanceError::Capacity);
    }
    let pairs = |list: &[(String, String)]| {
        list.iter()
            .map(|(a, b)| Ok(bit(a)? | bit(b)?))
            .collect::<Result<HashSet<u32>, BalanceError>>()
    };
    let same = pairs(&constraints.same_team)?;
    let split = pairs(&constraints.split_pairs)?;
    if !same.is_disjoint(&split) || split.iter().any(|p| p.is_power_of_two()) {
        return Err(BalanceError::Conflict);
    }
    let mut plans = Vec::new();
    for mask in 0_u32..(1 << n) {
        if mask.count_ones() as usize != n / 2
            || mask & blue != blue
            || mask & red != 0
            || ((blue | red) == 0 && mask & 1 == 0)
            || same.iter().any(|&p| mask & p != 0 && mask & p != p)
            || split.iter().any(|&p| (mask & p).count_ones() != 1)
        {
            continue;
        }
        let mut sides = [Vec::new(), Vec::new()];
        for (i, m) in members.iter().enumerate() {
            sides[usize::from(mask & (1 << i) == 0)].push(m.clone());
        }
        let [b, r] = sides;
        let blue = summary(b)?;
        let red = summary(r)?;
        let blue_win_prob = predict_win_prob(&skills(&blue), &skills(&red));
        plans.push(TeamPlan {
            score_gap: (blue.mean_score - red.mean_score).abs(),
            blue_win_prob,
            prob_gap: (blue_win_prob - 0.5).abs(),
            blue,
            red,
            ..Default::default()
        });
    }
    if plans.is_empty() {
        return Err(BalanceError::NoSolution);
    }
    // Quantize rather than using a non-transitive epsilon comparator.
    plans.sort_by_key(|p| {
        [
            p.prob_gap,
            p.score_gap,
            (p.blue.spread - p.red.spread).abs(),
        ]
        .map(|x| (x * 1e9).round() as i64)
    });
    Ok(plans)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partitions_and_constraints() {
        let members: Vec<_> = (0..10)
            .map(|i| BalanceMember {
                id: i.to_string(),
                ..Default::default()
            })
            .collect();
        for (n, count) in [(2, 1), (4, 3), (6, 10), (8, 35), (10, 126)] {
            assert_eq!(
                balance_teams(&members[..n], &BalanceConstraints::default())
                    .unwrap()
                    .len(),
                count
            );
        }
        let mut rules = BalanceConstraints {
            same_team: vec![("0".into(), "1".into())],
            split_pairs: vec![("1".into(), "2".into())],
            locked_red: vec!["0".into()],
            locked_blue: vec!["3".into()],
        };
        let plans = balance_teams(&members[..4], &rules).unwrap();
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].red.members[1].id, "1");
        rules.split_pairs.push(("1".into(), "0".into()));
        assert_eq!(balance_teams(&members, &rules), Err(BalanceError::Conflict));
        rules.locked_blue.push("0".into());
        assert_eq!(
            balance_teams(&members, &rules),
            Err(BalanceError::BothSides)
        );
    }
}
