use crate::http::{bytes, external_client, get, LcuError};
use moka::future::Cache;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    fs,
    sync::{Mutex, OnceCell, RwLock, Semaphore},
};

const DDRAGON: &str = "https://ddragon.leagueoflegends.com";
const CDRAGON_BASE: &str =
    "https://raw.communitydragon.org/latest/plugins/rcp-be-lol-game-data/global";
const CDRAGON_HOST: &str = "raw.communitydragon.org";
const CDRAGON_ALLOWED_PREFIX: &str = "/latest/plugins/rcp-be-lol-game-data/global/default/";
const CATALOG_FILE: &str = "catalog-zh_CN.json";
const CATALOG_REFRESH_COOLDOWN: Duration = Duration::from_secs(15);
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
static CDN_READS: Semaphore = Semaphore::const_new(6);
type Icon = Arc<[u8]>;
type Index = HashMap<i32, String>;

/// 海克斯强化稀有度等级（对应 WeGame 银 / 金 / 棱彩边框规则）。
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AugmentRarity {
    Silver,
    Gold,
    Prismatic,
    #[default]
    Unknown,
}

impl AugmentRarity {
    pub fn parse(raw: &str) -> Self {
        let lower = raw.trim().to_ascii_lowercase();
        if lower.contains("prismatic") {
            Self::Prismatic
        } else if lower.contains("gold") {
            Self::Gold
        } else if lower.contains("silver") {
            Self::Silver
        } else {
            Self::Unknown
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Silver => "白银",
            Self::Gold => "黄金",
            Self::Prismatic => "棱彩",
            Self::Unknown => "海克斯",
        }
    }
}

/// 单个游戏资源条目（中文名、图标路径及可选稀有度、描述与英雄定位）。
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct GameAssetEntry {
    pub name: String,
    pub icon_path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rarity: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub desc: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<String>,
}

/// 英雄、装备、召唤师技能与海克斯强化中文名/图标路径目录。
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct GameAssetCatalog {
    pub version: String,
    pub champions: HashMap<i32, GameAssetEntry>,
    pub items: HashMap<i32, GameAssetEntry>,
    pub spells: HashMap<i32, GameAssetEntry>,
    pub augments: HashMap<i32, GameAssetEntry>,
    pub cherry_augments: HashMap<i32, GameAssetEntry>,
    pub kiwi_augments: HashMap<i32, GameAssetEntry>,
}

impl GameAssetCatalog {
    pub fn is_empty(&self) -> bool {
        self.champions.is_empty()
            && self.items.is_empty()
            && self.spells.is_empty()
            && self.augments.is_empty()
            && self.cherry_augments.is_empty()
            && self.kiwi_augments.is_empty()
    }

    pub fn champion_name(&self, id: i32) -> String {
        lookup_name(&self.champions, id, "英雄")
    }

    pub fn champion_roles(&self, id: i32) -> &[String] {
        self.champions
            .get(&id)
            .map(|e| e.roles.as_slice())
            .unwrap_or(&[])
    }

    pub fn item_name(&self, id: i32) -> String {
        lookup_name(&self.items, id, "装备")
    }

    pub fn spell_name(&self, id: i32) -> String {
        lookup_name(&self.spells, id, "技能")
    }

    pub fn augment_name(&self, id: i32) -> String {
        self.augment_name_for_mode("", id)
    }

    pub fn augment_name_for_mode(&self, game_mode: &str, id: i32) -> String {
        if let Some(entry) = self.augment_entry_for_mode(game_mode, id) {
            let name = entry.name.trim();
            if !name.is_empty() {
                return name.to_string();
            }
        }
        format!("海克斯 #{id}")
    }

    pub fn has_augment_for_mode(&self, game_mode: &str, id: i32) -> bool {
        self.augment_entry_for_mode(game_mode, id)
            .is_some_and(|e| !e.icon_path.trim().is_empty())
    }

    pub fn augment_rarity_for_mode(&self, game_mode: &str, id: i32) -> AugmentRarity {
        self.augment_entry_for_mode(game_mode, id)
            .map(|e| AugmentRarity::parse(&e.rarity))
            .unwrap_or(AugmentRarity::Unknown)
    }

    pub fn augment_desc_for_mode(&self, game_mode: &str, id: i32) -> Option<&str> {
        self.augment_entry_for_mode(game_mode, id)
            .map(|e| e.desc.trim())
            .filter(|s| !s.is_empty())
    }

    fn augment_entry_for_mode(&self, game_mode: &str, id: i32) -> Option<&GameAssetEntry> {
        let maps = match normalize_augment_mode(game_mode) {
            "kiwi" => [&self.kiwi_augments, &self.augments, &self.cherry_augments],
            "cherry" => [&self.cherry_augments, &self.augments, &self.kiwi_augments],
            _ => [&self.augments, &self.cherry_augments, &self.kiwi_augments],
        };
        maps.into_iter().find_map(|m| m.get(&id))
    }
}

pub fn normalize_augment_mode(game_mode: &str) -> &'static str {
    if game_mode.eq_ignore_ascii_case("KIWI") {
        "kiwi"
    } else if game_mode.eq_ignore_ascii_case("CHERRY") {
        "cherry"
    } else {
        ""
    }
}

/// 将 LCU / DataDragon 英雄定位标识规范化为中文类型标签。
pub fn champion_role_label(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "fighter" => Some("战士"),
        "mage" => Some("法师"),
        "assassin" => Some("刺客"),
        "marksman" => Some("射手"),
        "tank" => Some("坦克"),
        "support" => Some("辅助"),
        _ => None,
    }
}

fn normalize_roles(roles: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for r in roles {
        let norm = r.trim().to_ascii_lowercase();
        if champion_role_label(&norm).is_some() && !out.contains(&norm) {
            out.push(norm);
        }
    }
    out
}

fn lookup_name(map: &HashMap<i32, GameAssetEntry>, id: i32, fallback_prefix: &str) -> String {
    map.get(&id)
        .map(|e| e.name.trim())
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("{fallback_prefix} #{id}"))
}

/// 校验并规范化 `/lol-game-data/assets/...` 路径，保留原始大小写供 LCU 请求使用。
pub(crate) fn sanitize_lcu_asset_path(icon_path: &str) -> Option<String> {
    let trimmed = icon_path.trim();
    if trimmed.is_empty()
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed.contains('\\')
        || trimmed.contains('%')
        || trimmed.contains('\0')
        || trimmed.contains('\r')
        || trimmed.contains('\n')
    {
        return None;
    }
    let without_leading = trimmed.strip_prefix('/')?;
    let mut parts = without_leading.split('/');
    let first = parts.next()?;
    let second = parts.next()?;
    if !first.eq_ignore_ascii_case("lol-game-data") || !second.eq_ignore_ascii_case("assets") {
        return None;
    }
    let rel_segs: Vec<&str> = parts.collect();
    if rel_segs.is_empty() {
        return None;
    }
    for seg in &rel_segs {
        if seg.is_empty() || *seg == "." || *seg == ".." {
            return None;
        }
    }
    Some(format!("/lol-game-data/assets/{}", rel_segs.join("/")))
}

/// 将 `/lol-game-data/assets/...` 图标路径转换为 CommunityDragon 公开 URL。
pub(crate) fn cdragon_asset_url(icon_path: &str) -> Option<String> {
    let sanitized = sanitize_lcu_asset_path(icon_path)?;
    let rel = sanitized
        .strip_prefix("/lol-game-data/assets/")?
        .to_ascii_lowercase();
    let candidate = format!("{CDRAGON_BASE}/default/{rel}");
    let parsed = Url::parse(&candidate).ok()?;
    if parsed.scheme() != "https"
        || parsed.host_str() != Some(CDRAGON_HOST)
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || !parsed.path().starts_with(CDRAGON_ALLOWED_PREFIX)
    {
        return None;
    }
    Some(parsed.to_string())
}

fn validate_ddragon_filename(file: &str) -> bool {
    !file.is_empty()
        && !file.contains("..")
        && file.ends_with(".png")
        && file
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn validate_ddragon_version(version: &str) -> bool {
    !version.is_empty()
        && !version.contains("..")
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn merge_lcu_entries(
    target: &mut HashMap<i32, GameAssetEntry>,
    incoming: HashMap<i32, GameAssetEntry>,
) {
    for (id, entry) in incoming {
        let name = entry.name.trim();
        if name.is_empty() {
            continue;
        }
        let icon_path = entry.icon_path.trim();
        let rarity = entry.rarity.trim();
        let desc = entry.desc.trim();
        let roles = normalize_roles(entry.roles);
        match target.get_mut(&id) {
            Some(existing) => {
                existing.name = name.to_string();
                if !icon_path.is_empty() {
                    existing.icon_path = icon_path.to_string();
                }
                if !rarity.is_empty() {
                    existing.rarity = rarity.to_string();
                }
                if !desc.is_empty() {
                    existing.desc = desc.to_string();
                }
                if !roles.is_empty() {
                    existing.roles = roles;
                }
            }
            None => {
                target.insert(
                    id,
                    GameAssetEntry {
                        name: name.to_string(),
                        icon_path: icon_path.to_string(),
                        rarity: rarity.to_string(),
                        desc: desc.to_string(),
                        roles,
                    },
                );
            }
        }
    }
}

fn merge_cdn_entries(
    target: &mut HashMap<i32, GameAssetEntry>,
    incoming: HashMap<i32, GameAssetEntry>,
) {
    for (id, entry) in incoming {
        let name = entry.name.trim();
        let icon_path = entry.icon_path.trim();
        let rarity = entry.rarity.trim();
        let desc = entry.desc.trim();
        let roles = normalize_roles(entry.roles);
        match target.get_mut(&id) {
            Some(existing) => {
                if existing.name.trim().is_empty() && !name.is_empty() {
                    existing.name = name.to_string();
                }
                if existing.icon_path.trim().is_empty() && !icon_path.is_empty() {
                    existing.icon_path = icon_path.to_string();
                }
                if existing.rarity.trim().is_empty() && !rarity.is_empty() {
                    existing.rarity = rarity.to_string();
                }
                if existing.desc.trim().is_empty() && !desc.is_empty() {
                    existing.desc = desc.to_string();
                }
                if existing.roles.is_empty() && !roles.is_empty() {
                    existing.roles = roles;
                }
            }
            None => {
                if !name.is_empty() {
                    target.insert(
                        id,
                        GameAssetEntry {
                            name: name.to_string(),
                            icon_path: icon_path.to_string(),
                            rarity: rarity.to_string(),
                            desc: desc.to_string(),
                            roles,
                        },
                    );
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Champion,
    Item,
    Spell,
    Augment,
}

impl Kind {
    fn directory(self) -> &'static str {
        match self {
            Self::Champion => "champions",
            Self::Item => "items",
            Self::Spell => "spells",
            Self::Augment => "augments",
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LocalChampionSummary {
    id: i32,
    #[serde(default)]
    name: String,
    #[serde(default)]
    square_portrait_path: String,
    #[serde(default)]
    roles: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LocalAssetItem {
    id: i32,
    #[serde(default)]
    name: String,
    #[serde(default)]
    icon_path: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LocalAugment {
    id: i32,
    #[serde(default, rename = "nameTRA")]
    name_tra: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    augment_small_icon_path: String,
    #[serde(default)]
    icon_path: String,
    #[serde(default)]
    augment_large_icon_path: String,
    #[serde(default)]
    rarity: String,
    #[serde(default)]
    summary_description: String,
    #[serde(default)]
    desc: String,
}

#[derive(Deserialize)]
struct DragonCatalog {
    data: HashMap<String, DragonEntry>,
}

#[derive(Deserialize)]
struct DragonEntry {
    #[serde(default)]
    key: String,
    #[serde(default)]
    name: String,
    image: DragonImage,
    #[serde(default)]
    tags: Vec<String>,
}

#[derive(Deserialize)]
struct DragonImage {
    full: String,
}

fn strip_html_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn parse_augments(rows: Vec<LocalAugment>, out: &mut HashMap<i32, GameAssetEntry>) -> usize {
    let mut inserted = 0;
    for row in rows {
        if row.id <= 0 {
            continue;
        }
        let name = if !row.name_tra.trim().is_empty() {
            row.name_tra.trim()
        } else {
            row.name.trim()
        };
        if name.is_empty() {
            continue;
        }
        let icon_path = [
            row.augment_small_icon_path,
            row.icon_path,
            row.augment_large_icon_path,
        ]
        .into_iter()
        .find_map(|s| sanitize_lcu_asset_path(&s))
        .unwrap_or_default();
        let raw_desc = if !row.summary_description.trim().is_empty() {
            row.summary_description.as_str()
        } else {
            row.desc.as_str()
        };
        let desc = strip_html_tags(raw_desc);
        out.insert(
            row.id,
            GameAssetEntry {
                name: name.to_string(),
                icon_path,
                rarity: row.rarity.trim().to_string(),
                desc,
                roles: Vec::new(),
            },
        );
        inserted += 1;
    }
    inserted
}

fn parse_augments_values(
    rows: Vec<serde_json::Value>,
    out: &mut HashMap<i32, GameAssetEntry>,
) -> usize {
    let valid: Vec<LocalAugment> = rows
        .into_iter()
        .filter_map(|v| serde_json::from_value::<LocalAugment>(v).ok())
        .collect();
    parse_augments(valid, out)
}

async fn fetch_dragon_version() -> Result<String, LcuError> {
    let _permit = CDN_READS.acquire().await.expect("static semaphore");
    let versions: Vec<String> = external_client()
        .get(format!("{DDRAGON}/api/versions.json"))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    versions
        .into_iter()
        .find(|v| validate_ddragon_version(v))
        .ok_or_else(|| LcuError::Invalid("empty or invalid CDN version list".into()))
}

async fn fetch_dragon_entries(
    version: &str,
    kind: &str,
    key_is_id: bool,
) -> Result<HashMap<i32, GameAssetEntry>, LcuError> {
    if !validate_ddragon_version(version) {
        return Err(LcuError::Invalid("invalid DataDragon version".into()));
    }
    let _permit = CDN_READS.acquire().await.expect("static semaphore");
    let data: DragonCatalog = external_client()
        .get(format!("{DDRAGON}/cdn/{version}/data/zh_CN/{kind}.json"))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(data
        .data
        .into_iter()
        .filter_map(|(map_key, entry)| {
            let raw_id = if key_is_id { &map_key } else { &entry.key };
            let id = raw_id.parse::<i32>().ok().filter(|&v| v > 0)?;
            let name = entry.name.trim().to_string();
            if name.is_empty() {
                return None;
            }
            let icon_path = if validate_ddragon_filename(&entry.image.full) {
                entry.image.full
            } else {
                String::new()
            };
            Some((
                id,
                GameAssetEntry {
                    name,
                    icon_path,
                    roles: normalize_roles(entry.tags),
                    ..Default::default()
                },
            ))
        })
        .collect())
}

async fn fetch_cdragon_augments(file: &str) -> Result<Vec<serde_json::Value>, LcuError> {
    let _permit = CDN_READS.acquire().await.expect("static semaphore");
    Ok(external_client()
        .get(format!("{CDRAGON_BASE}/zh_cn/v1/{file}"))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?)
}

#[derive(Default)]
struct Dragon {
    version: OnceCell<String>,
    champions: OnceCell<Index>,
    spells: OnceCell<Index>,
}

impl Dragon {
    async fn version(&self) -> Result<&str, LcuError> {
        let v = self.version.get_or_try_init(fetch_dragon_version).await?;
        if !validate_ddragon_version(v) {
            return Err(LcuError::Invalid("invalid DataDragon version".into()));
        }
        Ok(v.as_str())
    }

    async fn fetch(
        &self,
        kind: Kind,
        id: i32,
        hint_icon: Option<&str>,
    ) -> Result<Vec<u8>, LcuError> {
        if matches!(kind, Kind::Augment) {
            let path =
                hint_icon.ok_or_else(|| LcuError::Invalid(format!("unknown augment: {id}")))?;
            let url = cdragon_asset_url(path)
                .ok_or_else(|| LcuError::Invalid(format!("invalid augment icon: {path}")))?;
            let _permit = CDN_READS.acquire().await.expect("static semaphore");
            let resp = external_client()
                .get(url)
                .send()
                .await?
                .error_for_status()?;
            return Ok(resp.bytes().await?.to_vec());
        }
        let v = self.version().await?;
        let (folder, file) = match kind {
            Kind::Item => ("item", format!("{id}.png")),
            Kind::Champion | Kind::Spell => {
                let (name, folder, cache) = if matches!(kind, Kind::Champion) {
                    ("champion", "champion", &self.champions)
                } else {
                    ("summoner", "spell", &self.spells)
                };
                let file = if let Some(h) = hint_icon.filter(|s| validate_ddragon_filename(s)) {
                    h.to_string()
                } else {
                    let map = cache
                        .get_or_try_init(|| async {
                            let entries = fetch_dragon_entries(v, name, false).await?;
                            Ok::<Index, LcuError>(
                                entries.into_iter().map(|(k, e)| (k, e.icon_path)).collect(),
                            )
                        })
                        .await?;
                    map.get(&id)
                        .cloned()
                        .filter(|f| validate_ddragon_filename(f))
                        .ok_or_else(|| LcuError::Invalid(format!("unknown {name}: {id}")))?
                };
                (folder, file)
            }
            Kind::Augment => unreachable!(),
        };
        if !validate_ddragon_filename(&file) {
            return Err(LcuError::Invalid(format!(
                "invalid DataDragon file: {file}"
            )));
        }
        let candidate = format!("{DDRAGON}/cdn/{v}/img/{folder}/{file}");
        let expected_prefix = format!("/cdn/{v}/img/{folder}/");
        let parsed = Url::parse(&candidate)
            .map_err(|_| LcuError::Invalid("invalid DataDragon URL".into()))?;
        if parsed.scheme() != "https"
            || parsed.host_str() != Some("ddragon.leagueoflegends.com")
            || parsed.query().is_some()
            || parsed.fragment().is_some()
            || !parsed.path().starts_with(&expected_prefix)
        {
            return Err(LcuError::Invalid("blocked DataDragon URL boundary".into()));
        }
        let _permit = CDN_READS.acquire().await.expect("static semaphore");
        let response = external_client()
            .get(parsed)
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
    catalog: Arc<RwLock<GameAssetCatalog>>,
    catalog_lock: Arc<Mutex<()>>,
    last_catalog_refresh: Arc<Mutex<Option<Instant>>>,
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
            catalog: Arc::default(),
            catalog_lock: Arc::default(),
            last_catalog_refresh: Arc::default(),
        }
    }

    /// 清空内存图标缓存、目录缓存及刷新冷却状态。
    pub async fn clear_memory_cache(&self) {
        self.memory.invalidate_all();
        *self.catalog.write().await = GameAssetCatalog::default();
        *self.last_catalog_refresh.lock().await = None;
    }

    fn catalog_path(&self) -> Option<PathBuf> {
        self.root.as_ref().map(|p| p.join(CATALOG_FILE))
    }

    async fn read_disk_catalog(&self) -> Option<GameAssetCatalog> {
        let path = self.catalog_path()?;
        let raw = fs::read_to_string(path).await.ok()?;
        let cat: GameAssetCatalog = serde_json::from_str(&raw).ok()?;
        (!cat.is_empty()).then_some(cat)
    }

    pub async fn load_cached_catalog(&self) -> Option<GameAssetCatalog> {
        let cat = self.read_disk_catalog().await?;
        let mut guard = self.catalog.write().await;
        if guard.is_empty() {
            *guard = cat.clone();
        }
        Some(cat)
    }

    /// 加载中文名称-图标路径目录：并发读取 LCU 本地资产，并按缺项合并 DataDragon / CommunityDragon 后写盘。
    pub async fn load_catalog(&self) -> Result<GameAssetCatalog, LcuError> {
        let _serial = self.catalog_lock.lock().await;
        self.load_catalog_locked().await
    }

    async fn refresh_catalog_if_stale(&self) {
        let _serial = self.catalog_lock.lock().await;
        if let Some(last) = *self.last_catalog_refresh.lock().await {
            if last.elapsed() < CATALOG_REFRESH_COOLDOWN {
                return;
            }
        }
        let _ = self.load_catalog_locked().await;
    }

    async fn load_catalog_locked(&self) -> Result<GameAssetCatalog, LcuError> {
        let mut cat = self.catalog.read().await.clone();
        if cat.is_empty() {
            if let Some(disk) = self.read_disk_catalog().await {
                cat = disk;
            }
        }

        let (lcu_champs, lcu_items, lcu_spells, lcu_cherry, lcu_kiwi) = tokio::join!(
            get::<Vec<LocalChampionSummary>>("lol-game-data/assets/v1/champion-summary.json"),
            get::<Vec<LocalAssetItem>>("lol-game-data/assets/v1/items.json"),
            get::<Vec<LocalAssetItem>>("lol-game-data/assets/v1/summoner-spells.json"),
            get::<Vec<serde_json::Value>>("lol-game-data/assets/v1/cherry-augments.json"),
            get::<Vec<serde_json::Value>>("lol-game-data/assets/v1/kiwi-augments.json"),
        );

        let mut got_lcu_champ = false;
        let mut got_lcu_item = false;
        let mut got_lcu_spell = false;
        let mut got_lcu_cherry = false;
        let mut got_lcu_kiwi = false;

        if let Ok(list) = lcu_champs {
            let map: HashMap<i32, GameAssetEntry> = list
                .into_iter()
                .filter_map(|row| {
                    let name = row.name.trim().to_string();
                    (row.id > 0 && !name.is_empty()).then(|| {
                        (
                            row.id,
                            GameAssetEntry {
                                name,
                                icon_path: sanitize_lcu_asset_path(&row.square_portrait_path)
                                    .unwrap_or_default(),
                                roles: normalize_roles(row.roles),
                                ..Default::default()
                            },
                        )
                    })
                })
                .collect();
            if !map.is_empty() {
                merge_lcu_entries(&mut cat.champions, map);
                got_lcu_champ = true;
            }
        }
        if let Ok(list) = lcu_items {
            let map: HashMap<i32, GameAssetEntry> = list
                .into_iter()
                .filter_map(|row| {
                    let name = row.name.trim().to_string();
                    (row.id > 0 && !name.is_empty()).then(|| {
                        (
                            row.id,
                            GameAssetEntry {
                                name,
                                icon_path: sanitize_lcu_asset_path(&row.icon_path)
                                    .unwrap_or_default(),
                                ..Default::default()
                            },
                        )
                    })
                })
                .collect();
            if !map.is_empty() {
                merge_lcu_entries(&mut cat.items, map);
                got_lcu_item = true;
            }
        }
        if let Ok(list) = lcu_spells {
            let map: HashMap<i32, GameAssetEntry> = list
                .into_iter()
                .filter_map(|row| {
                    let name = row.name.trim().to_string();
                    (row.id > 0 && !name.is_empty()).then(|| {
                        (
                            row.id,
                            GameAssetEntry {
                                name,
                                icon_path: sanitize_lcu_asset_path(&row.icon_path)
                                    .unwrap_or_default(),
                                ..Default::default()
                            },
                        )
                    })
                })
                .collect();
            if !map.is_empty() {
                merge_lcu_entries(&mut cat.spells, map);
                got_lcu_spell = true;
            }
        }
        if let Ok(rows) = lcu_cherry {
            let mut parsed = HashMap::new();
            if parse_augments_values(rows, &mut parsed) > 0 {
                merge_lcu_entries(&mut cat.cherry_augments, parsed.clone());
                merge_cdn_entries(&mut cat.augments, parsed);
                got_lcu_cherry = true;
            }
        }
        if let Ok(rows) = lcu_kiwi {
            let mut parsed = HashMap::new();
            if parse_augments_values(rows, &mut parsed) > 0 {
                merge_lcu_entries(&mut cat.kiwi_augments, parsed.clone());
                merge_cdn_entries(&mut cat.augments, parsed);
                got_lcu_kiwi = true;
            }
        }
        if (got_lcu_champ || got_lcu_item || got_lcu_spell || got_lcu_cherry || got_lcu_kiwi)
            && cat.version.is_empty()
        {
            cat.version = "lcu-zh_CN".to_string();
        }

        let missing_champ_roles = cat
            .champions
            .iter()
            .filter(|(&id, _)| id > 0 && id < 10_000)
            .any(|(_, e)| e.roles.is_empty());
        let need_dragon_champ = !got_lcu_champ || cat.champions.len() < 100 || missing_champ_roles;
        let need_dragon_item = !got_lcu_item || cat.items.len() < 100;
        let need_dragon_spell = !got_lcu_spell || cat.spells.len() < 10;
        if need_dragon_champ || need_dragon_item || need_dragon_spell {
            if let Ok(v) = self.dragon.version().await {
                let v = v.to_string();
                if cat.version.is_empty() || cat.version == "lcu-zh_CN" {
                    cat.version = v.clone();
                }
                let (d_champ, d_item, d_spell) = tokio::join!(
                    async {
                        if need_dragon_champ {
                            fetch_dragon_entries(&v, "champion", false).await.ok()
                        } else {
                            None
                        }
                    },
                    async {
                        if need_dragon_item {
                            fetch_dragon_entries(&v, "item", true).await.ok()
                        } else {
                            None
                        }
                    },
                    async {
                        if need_dragon_spell {
                            fetch_dragon_entries(&v, "summoner", false).await.ok()
                        } else {
                            None
                        }
                    },
                );
                if let Some(map) = d_champ {
                    merge_cdn_entries(&mut cat.champions, map);
                }
                if let Some(map) = d_item {
                    merge_cdn_entries(&mut cat.items, map);
                }
                if let Some(map) = d_spell {
                    merge_cdn_entries(&mut cat.spells, map);
                }
            }
        }

        let (c_cherry, c_kiwi) = tokio::join!(
            async {
                if !got_lcu_cherry {
                    fetch_cdragon_augments("cherry-augments.json").await.ok()
                } else {
                    None
                }
            },
            async {
                if !got_lcu_kiwi {
                    fetch_cdragon_augments("kiwi-augments.json").await.ok()
                } else {
                    None
                }
            },
        );
        if let Some(rows) = c_cherry {
            let mut parsed = HashMap::new();
            if parse_augments_values(rows, &mut parsed) > 0 {
                merge_cdn_entries(&mut cat.cherry_augments, parsed.clone());
                merge_cdn_entries(&mut cat.augments, parsed);
            }
        }
        if let Some(rows) = c_kiwi {
            let mut parsed = HashMap::new();
            if parse_augments_values(rows, &mut parsed) > 0 {
                merge_cdn_entries(&mut cat.kiwi_augments, parsed.clone());
                merge_cdn_entries(&mut cat.augments, parsed);
            }
        }

        *self.last_catalog_refresh.lock().await = Some(Instant::now());
        if cat.is_empty() {
            return Err(LcuError::Invalid("未获取到任何游戏资源目录".into()));
        }
        *self.catalog.write().await = cat.clone();
        if let Some(path) = self.catalog_path() {
            if let Ok(json) = serde_json::to_vec(&cat) {
                write_atomic(&path, &json).await;
            }
        }
        Ok(cat)
    }

    pub async fn get_champion_icon(&self, id: i32) -> Result<Icon, LcuError> {
        self.load(Kind::Champion, "", id).await
    }
    pub async fn get_item_icon(&self, id: i32) -> Result<Icon, LcuError> {
        self.load(Kind::Item, "", id).await
    }
    pub async fn get_spell_icon(&self, id: i32) -> Result<Icon, LcuError> {
        self.load(Kind::Spell, "", id).await
    }
    pub async fn get_augment_icon(&self, id: i32) -> Result<Icon, LcuError> {
        self.get_augment_icon_for_mode("", id).await
    }
    pub async fn get_augment_icon_for_mode(&self, mode: &str, id: i32) -> Result<Icon, LcuError> {
        self.load(Kind::Augment, normalize_augment_mode(mode), id)
            .await
    }

    async fn catalog_icon_hint(&self, kind: Kind, mode: &str, id: i32) -> Option<String> {
        let guard = self.catalog.read().await;
        if matches!(kind, Kind::Augment) {
            return guard
                .augment_entry_for_mode(mode, id)
                .map(|e| e.icon_path.clone())
                .filter(|s| !s.trim().is_empty());
        }
        let map = match kind {
            Kind::Champion => &guard.champions,
            Kind::Item => &guard.items,
            Kind::Spell => &guard.spells,
            Kind::Augment => unreachable!(),
        };
        map.get(&id)
            .map(|e| e.icon_path.clone())
            .filter(|s| !s.trim().is_empty())
    }

    async fn load_local(
        &self,
        kind: Kind,
        id: i32,
        hint: Option<&str>,
    ) -> Result<Vec<u8>, LcuError> {
        if matches!(kind, Kind::Champion) {
            return bytes(&format!("lol-game-data/assets/v1/champion-icons/{id}.png")).await;
        }
        let path = hint
            .and_then(sanitize_lcu_asset_path)
            .ok_or_else(|| LcuError::Invalid("LCU icon path missing".into()))?;
        bytes(&path).await
    }

    async fn load(&self, kind: Kind, mode: &str, id: i32) -> Result<Icon, LcuError> {
        if id <= 0 {
            return Err(LcuError::Invalid("invalid icon id".into()));
        }
        let key = if matches!(kind, Kind::Augment) && !mode.is_empty() {
            format!("{}/{mode}/{id}.png", kind.directory())
        } else {
            format!("{}/{id}.png", kind.directory())
        };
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
                let mut hint = self.catalog_icon_hint(kind, mode, id).await;
                if hint.is_none() && matches!(kind, Kind::Augment) {
                    if self.catalog.read().await.is_empty() {
                        let _ = self.load_cached_catalog().await;
                        hint = self.catalog_icon_hint(kind, mode, id).await;
                    }
                    if hint.is_none() {
                        self.refresh_catalog_if_stale().await;
                        hint = self.catalog_icon_hint(kind, mode, id).await;
                    }
                }
                let data = match self.load_local(kind, id, hint.as_deref()).await {
                    Ok(data) if data.starts_with(PNG) => data,
                    _ => self.dragon.fetch(kind, id, hint.as_deref()).await?,
                };
                if !data.starts_with(PNG) {
                    return Err(LcuError::Invalid("invalid PNG".into()));
                }
                if let Some(path) = &path {
                    write_atomic(path, &data).await;
                }
                Ok(data.into())
            })
            .await
            .map_err(|e| LcuError::Invalid(e.to_string()))
    }
}

async fn write_atomic(path: &Path, data: &[u8]) {
    if let Some(dir) = path.parent() {
        if fs::create_dir_all(dir).await.is_ok() {
            let temp = path.with_extension(format!("{}.tmp", std::process::id()));
            if fs::write(&temp, data).await.is_ok() && fs::rename(&temp, path).await.is_err() {
                let _ = fs::write(path, data).await;
                let _ = fs::remove_file(&temp).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_roundtrip_and_fallback_names() {
        let mut cat = GameAssetCatalog::default();
        cat.champions.insert(
            103,
            GameAssetEntry {
                name: "九尾妖狐".into(),
                icon_path: "/lol-game-data/assets/v1/champion-icons/103.png".into(),
                ..Default::default()
            },
        );
        cat.augments.insert(
            1234,
            GameAssetEntry {
                name: "珠光护手".into(),
                icon_path: "/lol-game-data/assets/ASSETS/UX/Cherry/Augments/Icons/Jeweled.png"
                    .into(),
                rarity: "kPrismatic".into(),
                desc: "技能可以暴击".into(),
                roles: Vec::new(),
            },
        );
        let json = serde_json::to_string(&cat).unwrap();
        let decoded: GameAssetCatalog = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, cat);
        assert_eq!(decoded.champion_name(103), "九尾妖狐");
        assert_eq!(decoded.champion_name(999), "英雄 #999");
        assert_eq!(decoded.item_name(3031), "装备 #3031");
        assert_eq!(decoded.spell_name(4), "技能 #4");
        assert_eq!(decoded.augment_name(1234), "珠光护手");
        assert_eq!(
            decoded.augment_rarity_for_mode("KIWI", 1234),
            AugmentRarity::Prismatic
        );
        assert_eq!(
            decoded.augment_desc_for_mode("KIWI", 1234),
            Some("技能可以暴击")
        );
        assert_eq!(decoded.augment_name(888), "海克斯 #888");
    }

    #[test]
    fn cdragon_url_conversion_and_augment_parsing() {
        assert_eq!(
            cdragon_asset_url("/lol-game-data/assets/ASSETS/UX/Cherry/Augments/Icons/Foo_small.png")
                .as_deref(),
            Some("https://raw.communitydragon.org/latest/plugins/rcp-be-lol-game-data/global/default/assets/ux/cherry/augments/icons/foo_small.png")
        );
        assert_eq!(cdragon_asset_url(""), None);
        assert_eq!(cdragon_asset_url("/other/path/foo.png"), None);
        assert_eq!(
            cdragon_asset_url("/lol-game-data/assets/../secret.png"),
            None
        );

        let mut out = HashMap::new();
        let rows = vec![
            LocalAugment {
                id: 1,
                name_tra: "珠光护手".into(),
                name: "fallback".into(),
                augment_small_icon_path: "/lol-game-data/assets/v1/icon.png".into(),
                icon_path: String::new(),
                augment_large_icon_path: String::new(),
                rarity: "kPrismatic".into(),
                summary_description: "<rules>技能可暴击</rules>".into(),
                desc: String::new(),
            },
            LocalAugment {
                id: 2,
                name_tra: String::new(),
                name: "海克斯2".into(),
                augment_small_icon_path: String::new(),
                icon_path: "/lol-game-data/assets/v1/icon2.png".into(),
                augment_large_icon_path: String::new(),
                rarity: "kGold".into(),
                summary_description: String::new(),
                desc: "+40 技能急速".into(),
            },
            LocalAugment {
                id: -1,
                name_tra: "ignored".into(),
                name: String::new(),
                augment_small_icon_path: String::new(),
                icon_path: String::new(),
                augment_large_icon_path: String::new(),
                rarity: String::new(),
                summary_description: String::new(),
                desc: String::new(),
            },
        ];
        assert_eq!(parse_augments(rows, &mut out), 2);
        assert_eq!(out[&1].name, "珠光护手");
        assert_eq!(
            AugmentRarity::parse(&out[&1].rarity),
            AugmentRarity::Prismatic
        );
        assert_eq!(out[&1].desc, "技能可暴击");
        assert_eq!(out[&2].name, "海克斯2");
        assert_eq!(AugmentRarity::parse(&out[&2].rarity), AugmentRarity::Gold);
        assert_eq!(out[&2].desc, "+40 技能急速");
        assert!(!out.contains_key(&-1));
    }

    #[test]
    fn path_validation_blocks_traversal_and_encoding() {
        assert_eq!(
            sanitize_lcu_asset_path("/lol-game-data/assets/ASSETS/UX/Foo.png").as_deref(),
            Some("/lol-game-data/assets/ASSETS/UX/Foo.png")
        );
        for bad in [
            "/lol-game-data/assets/../secret.png",
            "/lol-game-data/assets/./a.png",
            "/lol-game-data/assets/a//b.png",
            "/lol-game-data/assets/a%2e%2e/b.png",
            "/lol-game-data/assets/a\\b.png",
            "/lol-game-data/assets/a.png?x=1",
            "/lol-game-data/assets/a.png#frag",
            "/other/path/a.png",
        ] {
            assert_eq!(sanitize_lcu_asset_path(bad), None, "should reject {bad}");
            assert_eq!(cdragon_asset_url(bad), None, "cdragon should reject {bad}");
        }
        assert!(validate_ddragon_filename("Ahri.png"));
        assert!(validate_ddragon_filename("3031.png"));
        assert!(!validate_ddragon_filename("../Ahri.png"));
        assert!(!validate_ddragon_filename("a/b.png"));
        assert!(!validate_ddragon_filename("a.png?x=1"));
        assert!(!validate_ddragon_filename("a.jpg"));
        assert!(validate_ddragon_version("14.24.1"));
        assert!(!validate_ddragon_version("14.24/../1"));
        assert!(!validate_ddragon_version("14.24/evil"));
    }

    #[test]
    fn mode_isolation_partial_fault_tolerance_and_merge() {
        let mut cat = GameAssetCatalog::default();
        cat.cherry_augments.insert(
            77,
            GameAssetEntry {
                name: "斗魂海克斯".into(),
                icon_path: "/lol-game-data/assets/v1/cherry77.png".into(),
                ..Default::default()
            },
        );
        cat.kiwi_augments.insert(
            77,
            GameAssetEntry {
                name: "大乱斗海克斯".into(),
                icon_path: "/lol-game-data/assets/v1/kiwi77.png".into(),
                ..Default::default()
            },
        );
        assert_eq!(cat.augment_name_for_mode("CHERRY", 77), "斗魂海克斯");
        assert_eq!(cat.augment_name_for_mode("KIWI", 77), "大乱斗海克斯");
        assert!(cat.has_augment_for_mode("KIWI", 77));

        let rows = vec![
            serde_json::json!({ "id": "oops", "nameTRA": "坏记录" }),
            serde_json::json!({ "id": 88, "nameTRA": "好记录", "iconPath": "/lol-game-data/assets/v1/good.png" }),
            serde_json::json!({ "id": 89, "nameTRA": "越界路径", "iconPath": "/lol-game-data/assets/../evil.png" }),
        ];
        let mut parsed = HashMap::new();
        assert_eq!(parse_augments_values(rows, &mut parsed), 2);
        assert_eq!(parsed[&88].icon_path, "/lol-game-data/assets/v1/good.png");
        assert!(parsed[&89].icon_path.is_empty());

        let mut items = HashMap::from([(
            1,
            GameAssetEntry {
                name: "本地名".into(),
                icon_path: String::new(),
                ..Default::default()
            },
        )]);
        let cdn = HashMap::from([
            (
                1,
                GameAssetEntry {
                    name: "CDN名".into(),
                    icon_path: "1.png".into(),
                    ..Default::default()
                },
            ),
            (
                2,
                GameAssetEntry {
                    name: "新装备".into(),
                    icon_path: "2.png".into(),
                    ..Default::default()
                },
            ),
        ]);
        merge_cdn_entries(&mut items, cdn);
        assert_eq!(items[&1].name, "本地名");
        assert_eq!(items[&1].icon_path, "1.png");
        assert_eq!(items[&2].name, "新装备");
    }
}
