use super::{get_summoner_by_name, get_summoner_by_puuid, model::valid_id, LobbyMember, Summoner};
use crate::http::{get, optional, LcuError};
use futures::{stream, StreamExt, TryStreamExt};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Lobby {
    game_config: GameConfig,
    is_custom_game: bool,
    members: Vec<Member>,
    local_member: Option<Member>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct GameConfig {
    is_custom: bool,
    is_custom_game: bool,
    custom_team100: Vec<Member>,
    custom_team200: Vec<Member>,
    custom_spectators: Vec<Member>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Member {
    puuid: String,
    summoner_id: Value,
    summoner_name: String,
    game_name: String,
    tag_line: String,
    is_bot: bool,
    bot_difficulty: Option<String>,
    is_spectator: bool,
}

impl Member {
    fn id(&self) -> u64 {
        self.summoner_id
            .as_u64()
            .or_else(|| self.summoner_id.as_str()?.parse().ok())
            .unwrap_or(0)
    }

    fn name(&self) -> String {
        if !self.game_name.is_empty() && !self.tag_line.is_empty() {
            format!("{}#{}", self.game_name, self.tag_line)
        } else {
            self.summoner_name.clone()
        }
    }

    fn same(&self, other: &Member) -> bool {
        if !self.puuid.is_empty() && !other.puuid.is_empty() {
            return self.puuid == other.puuid;
        }
        if self.id() != 0 && other.id() != 0 {
            return self.id() == other.id();
        }
        let label = self.name();
        label.contains('#') && label.eq_ignore_ascii_case(&other.name())
    }

    fn merge(&mut self, m: Member) {
        self.is_bot |= m.is_bot;
        self.is_spectator |= m.is_spectator;
        if self.puuid.is_empty() {
            self.puuid = m.puuid;
        }
        if self.id() == 0 {
            self.summoner_id = m.summoner_id;
        }
        if self.summoner_name.is_empty() {
            self.summoner_name = m.summoner_name;
        }
        if self.game_name.is_empty() {
            self.game_name = m.game_name;
        }
        if self.tag_line.is_empty() {
            self.tag_line = m.tag_line;
        }
    }
}

fn roster(lobby: Lobby) -> Option<Vec<Member>> {
    let cfg = lobby.game_config;
    if !cfg.is_custom && !cfg.is_custom_game && !lobby.is_custom_game {
        return None;
    }
    let mut members: Vec<Member> = Vec::new();
    for mut m in cfg
        .custom_team100
        .into_iter()
        .chain(cfg.custom_team200)
        .chain(lobby.members)
        .chain(lobby.local_member)
        .chain(cfg.custom_spectators.into_iter().map(|mut m| {
            m.is_spectator = true;
            m
        }))
    {
        m.is_bot |= m
            .bot_difficulty
            .as_deref()
            .is_some_and(|d| !d.is_empty() && !d.eq_ignore_ascii_case("none"));
        if !valid_id(&m.puuid) {
            m.puuid.clear();
        }
        if m.puuid.is_empty() && m.id() == 0 && !m.name().contains('#') {
            continue;
        }
        if let Some(old) = members.iter_mut().find(|old| old.same(&m)) {
            old.merge(m);
        } else {
            members.push(m);
        }
    }
    members.retain(|m| !m.is_bot && !m.is_spectator);
    Some(members)
}

async fn enrich(mut m: Member) -> Result<LobbyMember, LcuError> {
    if m.puuid.is_empty() || m.game_name.is_empty() || m.tag_line.is_empty() {
        let result = if !m.puuid.is_empty() {
            get_summoner_by_puuid(&m.puuid).await
        } else if m.id() > 0 {
            get::<Summoner>(&format!("lol-summoner/v1/summoners/{}", m.id())).await
        } else {
            get_summoner_by_name(&m.name()).await
        };
        match result {
            Ok(s) => {
                if m.puuid.is_empty() {
                    m.puuid = s.puuid;
                }
                if !s.game_name.is_empty() {
                    m.game_name = s.game_name;
                }
                if !s.tag_line.is_empty() {
                    m.tag_line = s.tag_line;
                }
            }
            Err(e) if m.puuid.is_empty() => return Err(e),
            Err(_) => {}
        }
    }
    if !valid_id(&m.puuid) {
        return Err(LcuError::Invalid("无法解析房间成员 PUUID".into()));
    }
    if let Some((name, tag)) = m.summoner_name.rsplit_once('#') {
        if m.game_name.is_empty() {
            m.game_name = name.into();
        }
        if m.tag_line.is_empty() {
            m.tag_line = tag.into();
        }
    } else if m.game_name.is_empty() {
        m.game_name = m.summoner_name;
    }
    Ok(LobbyMember {
        puuid: m.puuid,
        game_name: m.game_name,
        tag_line: m.tag_line,
    })
}

pub async fn get_custom_lobby_members() -> Result<Option<Vec<LobbyMember>>, LcuError> {
    let Some(lobby) = optional::<Lobby>("lol-lobby/v2/lobby").await? else {
        return Ok(None);
    };
    let Some(members) = roster(lobby) else {
        return Ok(None);
    };
    let mut resolved = stream::iter(members)
        .map(enrich)
        .buffered(3)
        .try_collect::<Vec<_>>()
        .await?;
    let mut seen = HashSet::new();
    resolved.retain(|m| seen.insert(m.puuid.clone()));
    Ok(Some(resolved))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn merge_custom_slots() {
        let lobby = serde_json::from_value(json!({
            "gameConfig":{"isCustom":true,"customTeam100":[{"summonerId":"12"},{"puuid":"bot","isBot":true}],
                "customTeam200":[{"puuid":"b"}],"customSpectators":[{"summonerId":7}]},
            "members":[{"summonerId":12,"puuid":"a"},{"puuid":"bot"},{"summonerId":"7","puuid":"spec"}],
            "localMember":{"puuid":"a","gameName":"A","tagLine":"1"},"invitations":[{"puuid":"pending"}]
        })).unwrap();
        let list = roster(lobby).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name(), "A#1");
        assert_eq!(list[1].puuid, "b");
        assert!(roster(Lobby::default()).is_none());
    }
}
