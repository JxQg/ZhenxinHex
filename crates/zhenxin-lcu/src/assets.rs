use crate::http::{bytes, external_client, get, LcuError};
use moka::future::Cache;
use serde::Deserialize;
use std::{collections::HashMap, path::PathBuf, sync::Arc};
use tokio::{fs, sync::OnceCell};

const CDN: &str = "https://ddragon.leagueoflegends.com";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
type Icon = Arc<[u8]>;
type Index = HashMap<i32, String>;

#[derive(Clone, Copy)]
enum Kind {
    Champion,
    Item,
    Spell,
}

impl Kind {
    fn directory(self) -> &'static str {
        match self {
            Self::Champion => "champions",
            Self::Item => "items",
            Self::Spell => "spells",
        }
    }

    async fn local(self, id: i32) -> Result<Vec<u8>, LcuError> {
        let root = "lol-game-data/assets/v1";
        let path = match self {
            Self::Champion => format!("{root}/champion-icons/{id}.png"),
            Self::Item | Self::Spell => {
                let index = if matches!(self, Self::Item) {
                    "items"
                } else {
                    "summoner-spells"
                };
                let data: Vec<LocalIcon> = get(&format!("{root}/{index}.json")).await?;
                data.into_iter()
                    .find(|entry| entry.id == id)
                    .map(|entry| entry.icon_path)
                    .filter(|s| s.starts_with("/lol-game-data/assets/"))
                    .ok_or_else(|| LcuError::Invalid("LCU icon missing".into()))?
            }
        };
        bytes(&path).await
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LocalIcon {
    id: i32,
    #[serde(default)]
    icon_path: String,
}

#[derive(Deserialize)]
struct Catalog {
    data: HashMap<String, Entry>,
}
#[derive(Deserialize)]
struct Entry {
    key: String,
    image: Image,
}
#[derive(Deserialize)]
struct Image {
    full: String,
}

async fn index(version: &str, kind: &str) -> Result<Index, LcuError> {
    let data: Catalog = external_client()
        .get(format!("{CDN}/cdn/{version}/data/en_US/{kind}.json"))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(data
        .data
        .into_values()
        .filter_map(|entry| Some((entry.key.parse().ok()?, entry.image.full)))
        .collect())
}

#[derive(Default)]
struct Dragon {
    version: OnceCell<String>,
    champions: OnceCell<Index>,
    spells: OnceCell<Index>,
}

impl Dragon {
    async fn fetch(&self, kind: Kind, id: i32) -> Result<Vec<u8>, LcuError> {
        let v = self
            .version
            .get_or_try_init(|| async {
                let versions: Vec<String> = external_client()
                    .get(format!("{CDN}/api/versions.json"))
                    .send()
                    .await?
                    .error_for_status()?
                    .json()
                    .await?;
                versions
                    .into_iter()
                    .next()
                    .ok_or_else(|| LcuError::Invalid("empty CDN version list".into()))
            })
            .await?;
        let (folder, file) = match kind {
            Kind::Item => ("item", format!("{id}.png")),
            Kind::Champion | Kind::Spell => {
                let (name, folder, cache) = if matches!(kind, Kind::Champion) {
                    ("champion", "champion", &self.champions)
                } else {
                    ("summoner", "spell", &self.spells)
                };
                let names = cache.get_or_try_init(|| index(v, name)).await?;
                let file = names
                    .get(&id)
                    .ok_or_else(|| LcuError::Invalid(format!("unknown {name}: {id}")))?;
                (folder, file.clone())
            }
        };
        let response = external_client()
            .get(format!("{CDN}/cdn/{v}/img/{folder}/{file}"))
            .send()
            .await?
            .error_for_status()?;
        Ok(response.bytes().await?.to_vec())
    }
}

#[derive(Clone)]
pub struct AssetManager {
    root: Option<PathBuf>,
    memory: Cache<String, Icon>,
    dragon: Arc<Dragon>,
}

impl Default for AssetManager {
    fn default() -> Self {
        Self::new()
    }
}

impl AssetManager {
    pub fn new() -> Self {
        Self {
            root: dirs::cache_dir()
                .or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from))
                .map(|root| root.join("ZhenxinHex/cache/assets")),
            memory: Cache::new(1024),
            dragon: Arc::default(),
        }
    }

    pub async fn get_champion_icon(&self, id: i32) -> Result<Icon, LcuError> {
        self.load(Kind::Champion, id).await
    }
    pub async fn get_item_icon(&self, id: i32) -> Result<Icon, LcuError> {
        self.load(Kind::Item, id).await
    }
    pub async fn get_spell_icon(&self, id: i32) -> Result<Icon, LcuError> {
        self.load(Kind::Spell, id).await
    }

    async fn load(&self, kind: Kind, id: i32) -> Result<Icon, LcuError> {
        if id <= 0 {
            return Err(LcuError::Invalid("invalid icon id".into()));
        }
        let key = format!("{}/{id}.png", kind.directory());
        let path = self.root.as_ref().map(|p| p.join(&key));
        self.memory
            .try_get_with(key, async {
                if let Some(path) = &path {
                    if let Ok(data) = fs::read(path).await {
                        if data.starts_with(PNG) {
                            return Ok::<Icon, LcuError>(data.into());
                        }
                    }
                }
                let data = match kind.local(id).await {
                    Ok(data) if data.starts_with(PNG) => data,
                    _ => self.dragon.fetch(kind, id).await?,
                };
                if !data.starts_with(PNG) {
                    return Err(LcuError::Invalid("invalid PNG".into()));
                }
                if let Some(path) = &path {
                    if let Some(dir) = path.parent() {
                        if fs::create_dir_all(dir).await.is_ok() {
                            let temp = path.with_extension(format!("{}.tmp", std::process::id()));
                            if fs::write(&temp, &data).await.is_ok()
                                && fs::rename(&temp, path).await.is_err()
                            {
                                let _ = fs::remove_file(temp).await;
                            }
                        }
                    }
                }
                Ok(data.into())
            })
            .await
            .map_err(|e| LcuError::Invalid(e.to_string()))
    }
}
