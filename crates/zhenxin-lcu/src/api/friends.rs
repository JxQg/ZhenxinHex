use super::{model::valid_id, sanitize_riot_query};
use crate::http::{get, LcuError};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct Friend {
    pub puuid: String,
    pub game_name: String,
    pub game_tag: String,
    pub name: String,
    pub availability: String,
    pub group_name: String,
    pub icon: i32,
    pub note: String,
}

fn normalize_friends(mut raw: Vec<Friend>) -> Vec<Friend> {
    let mut seen = HashSet::new();
    raw.retain_mut(|friend| {
        friend.puuid = friend.puuid.trim().to_owned();
        if !valid_id(&friend.puuid) || !seen.insert(friend.puuid.clone()) {
            return false;
        }
        friend.game_name = sanitize_riot_query(&friend.game_name);
        friend.game_tag = sanitize_riot_query(&friend.game_tag);
        friend.name = sanitize_riot_query(&friend.name);
        friend.group_name = sanitize_riot_query(&friend.group_name);
        friend.note = sanitize_riot_query(&friend.note);
        friend.availability = friend.availability.trim().to_owned();
        true
    });
    raw
}

pub async fn get_friends() -> Result<Vec<Friend>, LcuError> {
    let list = get::<Vec<Friend>>("lol-chat/v1/friends").await?;
    Ok(normalize_friends(list))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn deserializes_camel_case_and_defaults_missing_fields() {
        let friend: Friend = serde_json::from_value(json!({
            "puuid": "p1",
            "gameName": "West Wall",
            "gameTag": "CN1",
            "name": "West Wall#CN1",
            "availability": "chat",
            "groupName": "Team",
            "icon": 123,
            "note": "Captain"
        }))
        .unwrap();
        assert_eq!(
            friend,
            Friend {
                puuid: "p1".into(),
                game_name: "West Wall".into(),
                game_tag: "CN1".into(),
                name: "West Wall#CN1".into(),
                availability: "chat".into(),
                group_name: "Team".into(),
                icon: 123,
                note: "Captain".into(),
            }
        );
        assert_eq!(
            serde_json::from_value::<Friend>(json!({})).unwrap(),
            Friend::default()
        );
    }

    #[test]
    fn cleans_friend_fields() {
        let list = normalize_friends(vec![Friend {
            puuid: " p1 ".into(),
            game_name: "\u{2066} West Wall \u{2069}".into(),
            game_tag: " CN1\u{200B} ".into(),
            name: " West Wall＃CN1 ".into(),
            availability: " chat ".into(),
            group_name: " \u{FEFF}Team ".into(),
            icon: 123,
            note: " \u{202E}Captain ".into(),
        }]);
        assert_eq!(list.len(), 1);
        let friend = &list[0];
        assert_eq!(friend.puuid, "p1");
        assert_eq!(friend.game_name, "West Wall");
        assert_eq!(friend.game_tag, "CN1");
        assert_eq!(friend.name, "West Wall#CN1");
        assert_eq!(friend.availability, "chat");
        assert_eq!(friend.group_name, "Team");
        assert_eq!(friend.icon, 123);
        assert_eq!(friend.note, "Captain");
    }

    #[test]
    fn drops_invalid_puuids_and_keeps_the_first_duplicate() {
        let raw = [
            ("", ""),
            ("  ", ""),
            ("00000000-0000-0000-0000-000000000000", ""),
            (" 00000000-0000-0000-0000-000000000000 ", ""),
            (" p1 ", "First"),
            ("p2", "Second"),
            ("p1", "Duplicate"),
        ]
        .map(|(puuid, name)| Friend {
            puuid: puuid.into(),
            name: name.into(),
            ..Friend::default()
        });
        let normalized = normalize_friends(raw.into());
        let actual: Vec<_> = normalized
            .iter()
            .map(|friend| (friend.puuid.as_str(), friend.name.as_str()))
            .collect();
        assert_eq!(actual, [("p1", "First"), ("p2", "Second")]);
    }
}
