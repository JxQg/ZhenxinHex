use super::{model::valid_id, Summoner};
use crate::http::{get, optional, LcuError};
use serde::Deserialize;

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct AliasLookup {
    puuid: String,
    game_name: String,
    tag_line: String,
}

impl AliasLookup {
    fn fill_missing_riot_id(&self, summoner: &mut Summoner, game_name: &str, tag_line: &str) {
        for (field, alias, query) in [
            (&mut summoner.game_name, &self.game_name, game_name),
            (&mut summoner.tag_line, &self.tag_line, tag_line),
        ] {
            if field.is_empty() {
                *field = sanitize_riot_query(alias);
                if field.is_empty() {
                    field.push_str(query);
                }
            }
        }
    }
}

pub fn sanitize_riot_query(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter_map(|c| match c {
            '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2069}'
            | '\u{FEFF}' => None,
            '＃' => Some('#'),
            _ => Some(c),
        })
        .collect();
    cleaned.trim().to_owned()
}

fn split_riot_id(query: &str) -> Option<(&str, &str)> {
    let (game_name, tag_line) = query.rsplit_once('#')?;
    let (game_name, tag_line) = (game_name.trim(), tag_line.trim());
    (!game_name.is_empty() && !tag_line.is_empty()).then_some((game_name, tag_line))
}

pub async fn get_current_summoner() -> Result<Summoner, LcuError> {
    get("lol-summoner/v1/current-summoner").await
}

pub async fn get_summoner_by_name(name: &str) -> Result<Summoner, LcuError> {
    let cleaned = sanitize_riot_query(name);
    if cleaned.is_empty() {
        return Err(LcuError::Invalid("请输入召唤师名或 Riot ID".into()));
    }
    if let Some((game_name, tag_line)) = split_riot_id(&cleaned) {
        if let Some(alias) = optional::<AliasLookup>(&format!(
            "lol-summoner/v1/alias/lookup?gameName={}&tagLine={}",
            urlencoding::encode(game_name),
            urlencoding::encode(tag_line)
        ))
        .await?
        .filter(|alias| valid_id(&alias.puuid))
        {
            let mut summoner = get_summoner_by_puuid(&alias.puuid).await?;
            alias.fill_missing_riot_id(&mut summoner, game_name, tag_line);
            return Ok(summoner);
        }
    }
    get(&format!(
        "lol-summoner/v1/summoners?name={}",
        urlencoding::encode(&cleaned)
    ))
    .await
}

pub async fn get_summoner_by_puuid(puuid: &str) -> Result<Summoner, LcuError> {
    get(&format!(
        "lol-summoner/v2/summoners/puuid/{}",
        urlencoding::encode(puuid)
    ))
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cleans_bidi_isolates_from_riot_id() {
        let cleaned = sanitize_riot_query("\u{2066}西墙丶\u{2069}#\u{2066}41863\u{2069}");
        assert_eq!(cleaned, "西墙丶#41863");
        assert_eq!(split_riot_id(&cleaned), Some(("西墙丶", "41863")));
    }

    #[test]
    fn cleans_fullwidth_hash_and_invisible_characters() {
        let cleaned = sanitize_riot_query("\u{FEFF}  \u{200B} West\u{202E} Wall ＃  CN1  \u{FEFF}");
        assert_eq!(cleaned, "West Wall #  CN1");
        assert_eq!(split_riot_id(&cleaned), Some(("West Wall", "CN1")));
        assert_eq!(split_riot_id("West#Wall # CN1"), Some(("West#Wall", "CN1")));
    }

    #[test]
    fn does_not_split_legacy_names_or_incomplete_riot_ids() {
        for query in ["Legacy Name", "#", "West# ", " #CN1"] {
            assert_eq!(split_riot_id(query), None, "{query:?}");
        }
    }

    #[test]
    fn alias_fills_only_missing_fields_before_falling_back_to_query() {
        let alias: AliasLookup = serde_json::from_value(json!({
            "puuid": "player-id",
            "gameName": "\u{2066} Alias \u{2069}",
            "tagLine": "\u{200B} "
        }))
        .unwrap();
        assert_eq!(alias.puuid, "player-id");
        let mut summoner = Summoner::default();
        alias.fill_missing_riot_id(&mut summoner, "Query", "CN1");
        assert_eq!(summoner.game_name, "Alias");
        assert_eq!(summoner.tag_line, "CN1");

        let alias: AliasLookup = serde_json::from_value(json!({"tagLine": "CN2"})).unwrap();
        assert!(alias.game_name.is_empty());
        alias.fill_missing_riot_id(&mut summoner, "Query", "CN3");
        assert_eq!(summoner.game_name, "Alias");
        assert_eq!(summoner.tag_line, "CN1");
    }

    #[tokio::test]
    async fn empty_cleaned_query_is_rejected() {
        let result = get_summoner_by_name(" \u{200B}\u{FEFF} ").await;
        assert!(
            matches!(result, Err(LcuError::Invalid(message)) if message == "请输入召唤师名或 Riot ID")
        );
    }
}
