//! 天气数据：**实况走中国天气网（国家气象局站点观测，跟手机天气同源）**，
//! 三日高低温仍用 Open-Meteo（数值预报，免 key）+ IP 归属地自动定城市。
//!
//! 为什么两套：2026-09-30 同时刻实测温州，中国天气网 29° 阴 vs Open-Meteo 25.8° 雷阵雨
//! —— Open-Meteo 的 `current` 是数值模式插值，不是站点实况，跟手机对不上是必然的。
//! 中国天气网免 key 但要城市代码，代码表 = wxcities.txt（省|名|id），选城市时解析一次存 config。
//!
//! 30 分钟一轮刷新 → `Arc<RwLock<Option<WeatherSnap>>>`，同时 `emit("weather")`
//! 推给卡片页；并落盘 `%APPDATA%\mini-card\weather.json`，重启先显上次的值。
//! 城市来源两种：手动（config 里有坐标 → src="manual"）或自动（无坐标 → 按公网
//! IP 归属地猜，src="ip"；本机走代理时会猜成出口地，界面会如实标注来源）。
//!
//! HTTP 用 ureq（阻塞 + rustls 内置根证书），不引入 async 运行时。

use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// 预报主域 + 镜像。2026-11-14 实测：`api.open-meteo.com` 在本机解析到
/// `51.81.167.44`，443 直连/代理都超时；同厂商其他子域可达。镜像域与主域同参数、
/// 同 JSON 结构（`daily` 三日数组可直接喂 `parse_days`），主域恢复后自动回到主域。
const FORECAST_HOSTS: &[&str] = &[
    "https://api.open-meteo.com",
    "https://historical-forecast-api.open-meteo.com",
];
const AIR: &str = "https://air-quality-api.open-meteo.com/v1/air-quality";
const GEOCODE: &str = "https://geocoding-api.open-meteo.com/v1/search";
const IPWHO: &str = "https://ipwho.is/";
const IPAPI: &str = "http://ip-api.com/json/?lang=zh-CN";

/// 中国天气网实况。**必须带浏览器 UA + Referer，少了 UA 直接 403**（实测）；
/// 返回体是 `var dataSK={...};` 要自己剥壳。
const CMA_SK: &str = "http://d1.weather.com.cn/sk_2d/{}.html";
const CMA_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0 Safari/537.36";
const CMA_REFERER: &str = "http://www.weather.com.cn/";
/// 全国城市代码表，行格式 `省|名|id`（2567 条，见 wxcities.txt）
const WXCITIES: &str = include_str!("wxcities.txt");

/// 刷新间隔：30 分钟（设计稿写的就是 30 分钟一刷；每天 48 次 × 2 接口，远低于免费额度）
/// 轮询周期（外壳的 spawn 线程照它睡）
pub const PERIOD: Duration = Duration::from_secs(30 * 60);

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DayOut {
    /// 今天 / 明天 / 后天
    pub label: String,
    /// WMO 天气码
    pub code: i32,
    pub hi: f64,
    pub lo: f64,
}

/// 老缓存里没有 `aqi` 字段：默认 -1（= 没取到），别把缺字段读成 0（AQI 0 = 优）
fn minus_one() -> f64 {
    -1.0
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WeatherSnap {
    pub city: String,
    pub lat: f64,
    pub lon: f64,
    /// 当前气温 ℃
    pub temp: f64,
    pub code: i32,
    /// PM2.5 µg/m³，-1 = 没取到
    pub pm25: f64,
    /// 空气质量等级中文（优/良/轻度污染…），空 = 没取到
    pub air: String,
    /// 空气质量指数 AQI（中国天气网直给；走 PM2.5 兜底时按 HJ633 反算）。-1 = 没取到
    #[serde(default = "minus_one")]
    pub aqi: f64,
    /// 当前天气中文（晴/多云/阴…）
    pub text: String,
    pub humidity: i64,
    pub days: Vec<DayOut>,
    /// unix 秒
    pub at: i64,
    /// 城市来源：manual / ip
    pub src: String,
    /// 实况来源："中国天气网"（站点观测）/ "Open-Meteo"（数值模式兜底）
    #[serde(default)]
    pub provider: String,
    /// 用到的中国天气网城市代码（没解析出来 = 空）
    #[serde(default)]
    pub wx_id: Option<String>,
}

pub type SharedWeather = Arc<RwLock<Option<WeatherSnap>>>;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Place {
    /// "绍兴 · 浙江省"
    pub label: String,
    pub city: String,
    pub region: String,
    pub country: String,
    pub lat: f64,
    pub lon: f64,
}

/// 可比较、可哈希的地点身份：只由持久化配置推导，供 UI 状态机/天气服务按代次核对。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum WeatherLocation {
    Auto,
    /// 旧配置只有城市名、没有坐标：按名字手动定位。
    CityName(String),
    /// 新提交路径：城市名 + 经纬度（bit 精确比较）。
    Coordinates { city: String, lat_bits: u64, lon_bits: u64 },
}

impl WeatherLocation {
    pub fn from_config(cfg: &crate::config::Config) -> Self {
        let city = cfg.settings.weather_city.trim().to_lowercase();
        match (cfg.settings.weather_lat, cfg.settings.weather_lon) {
            (Some(lat), Some(lon)) if lat.is_finite() && lon.is_finite() && !city.is_empty() => Self::Coordinates {
                city,
                lat_bits: lat.to_bits(),
                lon_bits: lon.to_bits(),
            },
            _ if !city.is_empty() => Self::CityName(city),
            _ => Self::Auto,
        }
    }

    pub fn from_place(p: &Place) -> Self {
        Self::Coordinates {
            city: p.city.trim().to_lowercase(),
            lat_bits: p.lat.to_bits(),
            lon_bits: p.lon.to_bits(),
        }
    }

    pub fn city(&self) -> Option<&str> {
        match self {
            Self::Auto => None,
            Self::CityName(c) | Self::Coordinates { city: c, .. } => Some(c),
        }
    }

    pub fn matches_snapshot(&self, s: &WeatherSnap) -> bool {
        match self {
            Self::Auto => s.src == "ip",
            Self::CityName(city) => s.src == "manual" && s.city.trim().to_lowercase() == *city,
            Self::Coordinates { city, lat_bits, lon_bits } => {
                s.src == "manual"
                    && s.lat.to_bits() == *lat_bits
                    && s.lon.to_bits() == *lon_bits
                    && (city.is_empty() || s.city.trim().to_lowercase() == *city)
            }
        }
    }
}

/// 原子应用一个解析成功的命名地点：城市显示名、经纬度一起换，并清掉旧城市代码。
/// 不清其它设置、不写盘——写盘时机由外壳 UI 线程掌握。
pub fn apply_place_to_config(cfg: &mut crate::config::Config, place: &Place) {
    cfg.settings.weather_city = place.city.trim().to_string();
    cfg.settings.weather_lat = Some(place.lat);
    cfg.settings.weather_lon = Some(place.lon);
    cfg.settings.weather_wxid = None;
}

/// 自动检测：一次清空城市、经纬度和旧天气代码，真正回到 IP 定位。
pub fn apply_auto_to_config(cfg: &mut crate::config::Config) {
    cfg.settings.weather_city.clear();
    cfg.settings.weather_lat = None;
    cfg.settings.weather_lon = None;
    cfg.settings.weather_wxid = None;
}

/// 城市搜索的结果必须区分「查无结果」与「查询失败」，UI 才能给不同反馈。
#[derive(Clone, Debug, PartialEq)]
pub enum SearchOutcome {
    Found(Vec<Place>),
    NoResults,
    Failed(String),
}

/// WMO 天气码 → 中文（卡片和图标的映射在 web 侧，这里只给文案）
pub fn wmo_text(code: i32) -> &'static str {
    match code {
        0 => "晴",
        1 => "晴间多云",
        2 => "多云",
        3 => "阴",
        45 | 48 => "雾",
        51 | 53 | 55 => "毛毛雨",
        56 | 57 => "冻雨",
        61 => "小雨",
        63 => "中雨",
        65 => "大雨",
        66 | 67 => "冻雨",
        71 => "小雪",
        73 => "中雪",
        75 | 77 => "大雪",
        80 => "阵雨",
        81 | 82 => "强阵雨",
        85 | 86 => "阵雪",
        95 => "雷阵雨",
        96 | 99 => "雷暴冰雹",
        _ => "未知",
    }
}

/// PM2.5 → 中国 AQI 等级（HJ 633-2012 24h 均值分级）
pub fn air_text(pm25: f64) -> &'static str {
    if pm25 < 0.0 {
        ""
    } else if pm25 <= 35.0 {
        "优"
    } else if pm25 <= 75.0 {
        "良"
    } else if pm25 <= 115.0 {
        "轻度污染"
    } else if pm25 <= 150.0 {
        "中度污染"
    } else if pm25 <= 250.0 {
        "重度污染"
    } else {
        "严重污染"
    }
}

/// AQI（中国天气网 `aqi` 字段给的就是 AQI）→ 等级。HJ633-2012 分级，数字与 PM2.5 分界
/// 巧合同值但语义不同，别跟上面的 `air_text` 混用。
pub fn aqi_text(aqi: f64) -> &'static str {
    if aqi < 0.0 {
        ""
    } else if aqi <= 50.0 {
        "优"
    } else if aqi <= 100.0 {
        "良"
    } else if aqi <= 150.0 {
        "轻度污染"
    } else if aqi <= 200.0 {
        "中度污染"
    } else if aqi <= 300.0 {
        "重度污染"
    } else {
        "严重污染"
    }
}

/// PM2.5 24h 浓度 → 中国 AQI（HJ 633-2012 表1 的分段线性内插，向上取整）。
///
/// 只在「中国天气网没给 AQI、走了 Open-Meteo PM2.5 兜底」时才用；等级与数字必须不打架：
/// 向上取整能保证浓度刚过档位（如 35.1）时 AQI 也刚过 50，`air_text` / `aqi_text` 同档
/// （四舍五入会把 35.1 算成 50.1 → 显示 50 = 优，等级却是良）。
pub fn pm25_to_aqi(pm25: f64) -> f64 {
    // (浓度 下限, 上限, IAQI 下限, 上限)：HJ633-2012 表1 的 PM2.5 24h 档
    const B: [(f64, f64, f64, f64); 7] = [
        (0.0, 35.0, 0.0, 50.0),
        (35.0, 75.0, 50.0, 100.0),
        (75.0, 115.0, 100.0, 150.0),
        (115.0, 150.0, 150.0, 200.0),
        (150.0, 250.0, 200.0, 300.0),
        (250.0, 350.0, 300.0, 400.0),
        (350.0, 500.0, 400.0, 500.0),
    ];
    if !pm25.is_finite() || pm25 < 0.0 {
        return -1.0;
    }
    if pm25 >= 500.0 {
        return 500.0;
    }
    for (c0, c1, i0, i1) in B {
        if pm25 <= c1 {
            return (i0 + (i1 - i0) * (pm25 - c0) / (c1 - c0)).ceil();
        }
    }
    500.0
}

/// 中国天气网中文天气现象 → WMO 码（卡片图标走 `wmoIcon(code)`，分组口径沿用已删除的
/// 旧 WebView 版 `web/card.html`）。顺序要紧：先雷/雹、再雪、再雨，「雷阵雨」不能被「雨」吃掉。
pub fn cn_to_wmo(t: &str) -> i32 {
    let s = t.trim();
    if s.contains('雹') {
        return 96;
    }
    if s.contains("雷") {
        return 95;
    }
    if s.contains("雪") {
        if s.contains("雨夹雪") {
            return 66;
        }
        if s.contains("阵") {
            return 85;
        }
        if s.contains("中") {
            return 73;
        }
        if s.contains('大') || s.contains('暴') {
            return 75;
        }
        return 71;
    }
    if s.contains("雨") {
        if s.contains("毛毛") || s.contains("零星") {
            return 53;
        }
        if s.contains("冻") {
            return 66;
        }
        if s.contains("阵") {
            return 80;
        }
        if s.contains('暴') {
            return 65;
        }
        if s.contains("中") {
            return 63;
        }
        if s.contains('小') {
            return 61;
        }
        return 63;
    }
    if s.contains("雾") || s.contains("霾") || s.contains("烟") {
        return 45;
    }
    if s.contains('沙') || s.contains('尘') {
        return 45;
    }
    if s.contains("阴") {
        return 3;
    }
    if s.contains("多云") || s.contains("少云") || s.contains("晴间") {
        return 2;
    }
    if s.contains("晴") {
        return 0;
    }
    if s.contains("云") {
        return 2;
    }
    3
}

/// `省|名|id` 代码表（wxcities.txt，2567 条）；解析一次常驻
fn wx_table() -> &'static [(&'static str, &'static str, &'static str)] {
    static T: std::sync::OnceLock<Vec<(&'static str, &'static str, &'static str)>> =
        std::sync::OnceLock::new();
    T.get_or_init(|| {
        WXCITIES
            .lines()
            .filter_map(|l| {
                let mut it = l.split('|');
                let p = it.next()?;
                let n = it.next()?;
                let id = it.next()?;
                Some((p, n, id))
            })
            .collect()
    })
}

/// 「温州市」→「温州」（≥2 字才剥，防止单字被剥空）
fn strip_city(name: &str) -> &str {
    // 顺序：长后缀在前，否则「广西壮族自治区」会被「自治区」剥成「广西壮族」
    for suf in ["特别行政区", "维吾尔自治区", "壮族自治区", "回族自治区", "自治区", "地区", "省", "市", "县", "区", "盟"] {
        if let Some(b) = name.strip_suffix(suf) {
            if b.chars().count() >= 2 {
                return b;
            }
        }
    }
    name
}

/// 城市名 + 省 → 中国天气网城市代码。查不到返回 None，实况回退 Open-Meteo。
/// Photon 会返回「温州南」「温州龙湾国际机场」这类 POI，精确名查不到时按最长前缀兜底。
pub fn wx_resolve(city: &str, region: &str) -> Option<String> {
    let t = wx_table();
    let city = city.trim();
    let region = strip_city(region.trim()); // 「浙江省」→「浙江」；strip_city 只剥后缀，省名同样适用

    let mut names: Vec<&str> = vec![city];
    let stripped = strip_city(city);
    if stripped != city {
        names.push(stripped);
    }

    for n in &names {
        let mut hits: Vec<&(&str, &str, &str)> =
            t.iter().filter(|(_, name, _)| name == n).collect();
        if !region.is_empty() {
            let f: Vec<_> = hits.iter().copied().filter(|(p, _, _)| *p == region).collect();
            if !f.is_empty() {
                hits = f;
            }
        }
        if let Some((_, _, id)) = hits.first() {
            return Some((*id).to_owned());
        }
    }
    for n in &names {
        let mut hits: Vec<&(&str, &str, &str)> = t
            .iter()
            .filter(|(_, name, _)| name.chars().count() >= 2 && n.starts_with(name))
            .collect();
        if !region.is_empty() {
            let f: Vec<_> = hits.iter().copied().filter(|(p, _, _)| *p == region).collect();
            if !f.is_empty() {
                hits = f;
            }
        }
        hits.sort_by_key(|(_, name, _)| std::cmp::Reverse(name.chars().count()));
        if let Some((_, _, id)) = hits.first() {
            return Some((*id).to_owned());
        }
    }
    None
}

#[derive(Debug)]
struct CmaNow {
    temp: f64,
    text: String,
    hum: i64,
    aqi: f64,
}

/// 中国天气网实况（带 UA/Referer；任一步失败返回 None → 调用方回退 Open-Meteo）
fn cma_current(id: &str) -> Option<CmaNow> {
    let url = CMA_SK.replace("{}", id);
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(12)))
        .build()
        .new_agent();
    let body = agent
        .get(&url)
        .header("User-Agent", CMA_UA)
        .header("Referer", CMA_REFERER)
        .call()
        .ok()?
        .body_mut()
        .read_to_string()
        .ok()?;
    let t = body.trim().trim_start_matches("var dataSK=").trim_end_matches(';').trim();
    let v: serde_json::Value = serde_json::from_str(t).ok()?;
    let temp = v
        .get("temp")
        .and_then(|x| x.as_str())
        .and_then(|x| x.parse::<f64>().ok())?;
    let text = v.get("weather").and_then(|x| x.as_str()).unwrap_or("").trim().to_owned();
    if text.is_empty() {
        return None;
    }
    let hum = v
        .get("SD")
        .and_then(|x| x.as_str())
        .and_then(|x| x.trim_end_matches('%').trim().parse::<i64>().ok())
        .unwrap_or(-1);
    let aqi = v
        .get("aqi")
        .and_then(|x| x.as_str())
        .and_then(|x| x.parse::<f64>().ok())
        .unwrap_or(-1.0);
    Some(CmaNow { temp, text, hum, aqi })
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn cache_path() -> PathBuf {
    crate::config::path().with_file_name("weather.json")
}

fn get_json(url: &str) -> Option<serde_json::Value> {
    get_json_timeout(url, 12)
}

fn get_json_timeout(url: &str, secs: u64) -> Option<serde_json::Value> {
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(secs)))
        .build()
        .new_agent();
    let text = agent.get(url).call().ok()?.body_mut().read_to_string().ok()?;
    serde_json::from_str(&text).ok()
}

/// 三日预报：主域不通时依次走镜像；每源 5s 超时（别让一次刷新卡 12s）。
/// 全失败返回 None，调用方保留旧 `days`（见 `merge_missing_days`）。
fn forecast_json(lat: f64, lon: f64) -> Option<serde_json::Value> {
    let q = format!(
        "?latitude={:.4}&longitude={:.4}&current=temperature_2m,relative_humidity_2m,weather_code\
         &daily=weather_code,temperature_2m_max,temperature_2m_min&timezone=auto&forecast_days=3",
        lat, lon
    );
    for host in FORECAST_HOSTS {
        let url = format!("{host}/v1/forecast{q}");
        if let Some(v) = get_json_timeout(&url, 5) {
            return Some(v);
        }
    }
    None
}

fn f(v: &serde_json::Value, k: &str) -> f64 {
    v.get(k).and_then(|x| x.as_f64()).unwrap_or(f64::NAN)
}

/// 按公网 IP 猜城市。本机开着系统代理时拿到的是代理出口地（改成手动指定即可）。
fn ip_locate() -> Option<(String, f64, f64)> {
    if let Some(v) = get_json(IPWHO) {
        if v.get("success").and_then(|x| x.as_bool()).unwrap_or(false) {
            let city = v.get("city").and_then(|x| x.as_str()).unwrap_or("").to_owned();
            let lat = f(&v, "latitude");
            let lon = f(&v, "longitude");
            if !city.is_empty() && lat.is_finite() && lon.is_finite() {
                return Some((city, lat, lon));
            }
        }
    }
    // 兜底：ip-api（中文，免费版仅 HTTP）
    if let Some(v) = get_json(IPAPI) {
        if v.get("status").and_then(|x| x.as_str()) == Some("success") {
            let city = v.get("city").and_then(|x| x.as_str()).unwrap_or("").to_owned();
            let lat = f(&v, "lat");
            let lon = f(&v, "lon");
            if !city.is_empty() && lat.is_finite() && lon.is_finite() {
                return Some((city, lat, lon));
            }
        }
    }
    None
}

/// 城市名 → 候选坐标（主界面「搜索城市」用）
///
/// 主用 Photon（komoot，OSM 数据，免 key，中文地名全 —— 实测 Open-Meteo 自家的
/// 地理编码查「绍兴」只给四川一个小村，浙江绍兴根本没有，不能当主源）；
/// Photon 不通时回退 Open-Meteo 地理编码。
pub fn search(q: &str) -> Vec<Place> {
    match search_places(q) {
        SearchOutcome::Found(v) => v,
        SearchOutcome::NoResults | SearchOutcome::Failed(_) => Vec::new(),
    }
}

/// 可观测的城市搜索：主源 Photon（中文地名全），失败或空时回退 Open-Meteo 地理编码。
/// 两者都成功且都为空才是 `NoResults`；网络/解析不可达返回 `Failed`，不再与空混为一谈。
pub fn search_places(q: &str) -> SearchOutcome {
    let q = q.trim();
    if q.is_empty() {
        return SearchOutcome::NoResults;
    }
    classify_search_results(photon(q), openmeteo_geo(q))
}

/// 纯分类器：把两个 provider 的假响应/真响应统一成可区分结果，单测不访问网络。
pub fn classify_search_results(
    primary: Result<Vec<Place>, String>,
    fallback: Result<Vec<Place>, String>,
) -> SearchOutcome {
    match &primary {
        Ok(v) if !v.is_empty() => return SearchOutcome::Found(v.clone()),
        _ => {}
    }
    match fallback {
        Ok(v) if !v.is_empty() => SearchOutcome::Found(v),
        Ok(_) => SearchOutcome::NoResults,
        Err(e2) => match &primary {
            Ok(_) => SearchOutcome::Failed(format!("备用地理编码不可达：{e2}")),
            Err(e1) => SearchOutcome::Failed(format!("地理编码不可达：{e1}；备用：{e2}")),
        },
    }
}

fn photon(q: &str) -> Result<Vec<Place>, String> {
    let url = format!("https://photon.komoot.io/api/?q={}&limit=10", urlencode(q));
    let v = get_json(&url).ok_or_else(|| "Photon 请求失败".to_string())?;
    let Some(arr) = v.get("features").and_then(|x| x.as_array()) else {
        return Ok(Vec::new());
    };
    let mut out: Vec<Place> = Vec::new();
    for f in arr {
        let Some(p) = f.get("properties") else { continue };
        let city = p.get("name").and_then(|x| x.as_str()).unwrap_or("").trim().to_owned();
        if city.is_empty() {
            continue;
        }
        let region = p
            .get("state")
            .and_then(|x| x.as_str())
            .or_else(|| p.get("county").and_then(|x| x.as_str()))
            .unwrap_or("")
            .to_owned();
        let country = p.get("country").and_then(|x| x.as_str()).unwrap_or("");
        let coords = f
            .get("geometry")
            .and_then(|g| g.get("coordinates"))
            .and_then(|c| c.as_array());
        let lon = coords.and_then(|c| c.first()).and_then(|x| x.as_f64());
        let lat = coords.and_then(|c| c.get(1)).and_then(|x| x.as_f64());
        let (Some(lat), Some(lon)) = (lat, lon) else { continue };
        let mut label = city.clone();
        if !region.is_empty() && region != city {
            label.push_str(" · ");
            label.push_str(&region);
        }
        if !country.is_empty() && country != "中国" && country != "China" {
            label.push_str(" · ");
            label.push_str(country);
        }
        if out.iter().any(|o| o.label == label) {
            continue;   // OSM 里同名节点很多（车站/路口），按标签去重
        }
        out.push(Place { label, city, region, country: country.to_string(), lat, lon });
        if out.len() >= 8 {
            break;
        }
    }
    Ok(out)
}

fn openmeteo_geo(q: &str) -> Result<Vec<Place>, String> {
    let url = format!(
        "{}?name={}&count=8&language=zh&format=json",
        GEOCODE,
        urlencode(q)
    );
    let v = get_json(&url).ok_or_else(|| "Open-Meteo 地理编码请求失败".to_string())?;
    let Some(arr) = v.get("results").and_then(|x| x.as_array()) else {
        return Ok(Vec::new());
    };
    Ok(arr.iter()
        .filter_map(|r| {
            let city = r.get("name").and_then(|x| x.as_str())?.to_owned();
            let region = r
                .get("admin1")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_owned();
            let country = r.get("country").and_then(|x| x.as_str()).unwrap_or("");
            let lat = f(r, "latitude");
            let lon = f(r, "longitude");
            if !lat.is_finite() || !lon.is_finite() {
                return None;
            }
            let mut label = city.clone();
            if !region.is_empty() && region != city {
                label.push_str(" · ");
                label.push_str(&region);
            }
            if !country.is_empty() && country != "中国" {
                label.push_str(" · ");
                label.push_str(country);
            }
            Some(Place { label, city, region, country: country.to_string(), lat, lon })
        })
        .collect())
}

fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

/// 取一轮数据：定位 → 中国天气网实况（拿不到回退 Open-Meteo 实况）→ 三日预报（Open-Meteo）
///
/// 两套数据的分工：实况温度/现象/湿度/AQI 用中国天气网（站点观测，跟手机同一套），
/// 三日高低温仍用 Open-Meteo（数值预报，免 key 且误差小）。任一源挂了都能单独兜底。
pub fn fetch(cfg: &crate::config::Config) -> Result<WeatherSnap, String> {
    let manual = matches!(
        (cfg.settings.weather_lat, cfg.settings.weather_lon),
        (Some(_), Some(_))
    );
    let (city, lat, lon, src) = if manual {
        (
            cfg.settings.weather_city.clone(),
            cfg.settings.weather_lat.unwrap(),
            cfg.settings.weather_lon.unwrap(),
            "manual".to_owned(),
        )
    } else {
        // 手动改过城市名但没坐标：先按名字查一次；否则按 IP 猜
        let named = if cfg.settings.weather_city.trim().is_empty() {
            None
        } else {
            search(&cfg.settings.weather_city).into_iter().next()
        };
        match named {
            Some(p) => (p.city, p.lat, p.lon, "manual".to_owned()),
            None => {
                let (c, la, lo) = ip_locate().ok_or("定位失败（IP 归属地不可达）")?;
                (c, la, lo, "ip".to_owned())
            }
        }
    };

    // ① 城市代码：选城市时存的优先，老 config 没存就按名字现查一次
    let wxid = cfg
        .settings
        .weather_wxid
        .clone()
        .filter(|s| !s.is_empty())
        .or_else(|| wx_resolve(&city, ""));
    let cma = wxid.as_deref().and_then(cma_current);

    // ② 三日预报（Open-Meteo 主域 → 镜像）。实况有中国天气网时预报挂了也不致命
    let v = forecast_json(lat, lon);
    let cur = v.as_ref().and_then(|x| x.get("current"));
    let days = v
        .as_ref()
        .and_then(|x| x.get("daily"))
        .map(parse_days)
        .unwrap_or_default();

    // ③ 实况：中国天气网优先，Open-Meteo 兜底
    let mut provider = "Open-Meteo".to_owned();
    let (temp, code, text, humidity) = if let Some(c) = cma.as_ref() {
        provider = "中国天气网".to_owned();
        (c.temp, cn_to_wmo(&c.text), c.text.clone(), c.hum)
    } else if let Some(cur) = cur {
        let code = cur.get("weather_code").and_then(|x| x.as_i64()).unwrap_or(-1) as i32;
        (
            f(cur, "temperature_2m"),
            code,
            wmo_text(code).to_owned(),
            cur.get("relative_humidity_2m").and_then(|x| x.as_i64()).unwrap_or(-1),
        )
    } else {
        return Err("天气接口不可达".to_owned());
    };

    // ④ 空气质量：中国天气网直接给 AQI；没有才去 Open-Meteo 空气接口要 PM2.5
    let mut pm25 = -1.0;
    let mut air = String::new();
    let mut aqi = -1.0;
    if let Some(c) = cma.as_ref() {
        if c.aqi >= 0.0 {
            aqi = c.aqi;
            air = aqi_text(c.aqi).to_owned();
        }
    }
    if air.is_empty() {
        let a_url = format!(
            "{}?latitude={:.4}&longitude={:.4}&current=pm2_5&timezone=auto",
            AIR, lat, lon
        );
        if let Some(p) = get_json(&a_url)
            .and_then(|a| a.get("current").and_then(|c| c.get("pm2_5")).and_then(|x| x.as_f64()))
        {
            pm25 = p;
            air = air_text(p).to_owned();
            // 卡片显示的是 AQI 指数（2026-11-29 用户「空气良 + 数值」）：只有浓度时反算，
            // 这样等级（air_text）与数字（pm25_to_aqi）永远落在同一档
            if aqi < 0.0 {
                aqi = pm25_to_aqi(p);
            }
        }
    }

    Ok(WeatherSnap {
        city,
        lat,
        lon,
        temp,
        code,
        humidity,
        pm25,
        air,
        aqi,
        text,
        days,
        at: now(),
        src,
        provider,
        wx_id: wxid,
    })
}

/// Open-Meteo `daily` → 三日（今天/明天/后天）
fn parse_days(d: &serde_json::Value) -> Vec<DayOut> {
    let codes = d.get("weather_code").and_then(|x| x.as_array());
    let his = d.get("temperature_2m_max").and_then(|x| x.as_array());
    let los = d.get("temperature_2m_min").and_then(|x| x.as_array());
    let lbl = ["今天", "明天", "后天"];
    let mut days = Vec::new();
    for i in 0..3 {
        let code = codes.and_then(|a| a.get(i)).and_then(|x| x.as_i64()).unwrap_or(-1) as i32;
        let hi = his.and_then(|a| a.get(i)).and_then(|x| x.as_f64()).unwrap_or(f64::NAN);
        let lo = los.and_then(|a| a.get(i)).and_then(|x| x.as_f64()).unwrap_or(f64::NAN);
        days.push(DayOut { label: lbl[i].to_owned(), code, hi, lo });
    }
    days
}

pub fn read_cache() -> Option<WeatherSnap> {
    let text = std::fs::read_to_string(cache_path()).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn write_cache(s: &WeatherSnap) {
    if let Ok(text) = serde_json::to_string(s) {
        let _ = std::fs::write(cache_path(), text);
    }
}

/// 地点已切换时清掉旧地点缓存，避免下次启动在抓取失败时把旧城市贴到新城市名下。
pub fn clear_cache() {
    let _ = std::fs::remove_file(cache_path());
}

/// 新快照缺预报时沿用上一份好 `days`（预报源抖动/不可达时卡面不再被清空）。
/// 返回是否真的沿用了旧值。
pub fn merge_missing_days(new: &mut WeatherSnap, old: Option<&WeatherSnap>) -> bool {
    if !new.days.is_empty() {
        return false;
    }
    let Some(old) = old.filter(|o| !o.days.is_empty()) else {
        return false;
    };
    new.days = old.days.clone();
    true
}

/// 拉一轮：取配置 → 抓 → 写共享 → 落盘。**只管取数，不负责广播**
/// （emit 是外壳的事：壳侧实现仍在 `src-tauri/src/weather.rs`，旧 Tauri 版已删除；自绘版自己推）。
pub fn refresh_local(shared: &SharedWeather) -> Result<WeatherSnap, String> {
    let cfg = crate::config::Config::load();
    let mut s = fetch(&cfg)?;
    // 预报失败只允许**同一地点**沿用上一次好的三日预报；不能把旧城市预报沿给新城市。
    let location = WeatherLocation::from_config(&cfg);
    let old = shared
        .read()
        .map(|g| g.clone())
        .unwrap_or_default()
        .or_else(read_cache);
    let same_place = old.as_ref().filter(|o| location.matches_snapshot(o));
    merge_missing_days(&mut s, same_place);
    *shared.write().unwrap() = Some(s.clone());
    write_cache(&s);
    Ok(s)
}

/// 开机：把上次落盘的值先贴进共享（卡片立刻有数）
pub fn seed(shared: &SharedWeather) {
    if let Some(old) = read_cache() {
        *shared.write().unwrap() = Some(old);
    }
}




#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wx_resolve_known_cities() {
        // 精确名 + 省
        assert_eq!(wx_resolve("温州", "浙江省").as_deref(), Some("101210701"));
        assert_eq!(wx_resolve("绍兴", "浙江").as_deref(), Some("101210501"));
        // 带后缀 / 不给省
        assert_eq!(wx_resolve("温州市", "").as_deref(), Some("101210701"));
        assert_eq!(wx_resolve("绍兴", "").as_deref(), Some("101210501"));
        // Photon 会返回 POI：最长前缀兜底
        assert_eq!(wx_resolve("温州南", "浙江省").as_deref(), Some("101210701"));
        assert_eq!(wx_resolve("温州龙湾国际机场", "浙江省").as_deref(), Some("101210701"));
        // 重名城市靠省区分（朝阳：北京 / 辽宁）
        assert_eq!(wx_resolve("朝阳", "辽宁").as_deref(), Some("101071201"));
        assert_eq!(wx_resolve("朝阳", "北京").as_deref(), Some("101010300"));
        // 查不到必须是 None（调用方回退 Open-Meteo），不能瞎猜
        assert_eq!(wx_resolve("不存在的城市xyz", "火星省"), None);
    }

    #[test]
    fn cn_wmo_groups_match_card_icons() {
        assert_eq!(cn_to_wmo("晴"), 0);
        assert_eq!(cn_to_wmo("多云"), 2);
        assert_eq!(cn_to_wmo("阴"), 3);
        assert_eq!(cn_to_wmo("小雨"), 61);
        assert_eq!(cn_to_wmo("中雨"), 63);
        assert_eq!(cn_to_wmo("阵雨"), 80);
        assert_eq!(cn_to_wmo("雷阵雨"), 95); // 不能被「雨」分支吃掉
        assert_eq!(cn_to_wmo("雷暴冰雹"), 96);
        assert_eq!(cn_to_wmo("中雪"), 73);
        assert_eq!(cn_to_wmo("雾"), 45);
    }

    #[test]
    fn aqi_grades() {
        assert_eq!(aqi_text(30.0), "优");
        assert_eq!(aqi_text(60.0), "良");
        assert_eq!(aqi_text(160.0), "中度污染");
        assert_eq!(aqi_text(-1.0), "");
    }

    /// 2026-11-29 用户「天气卡空气质量换成空气良+数值」：只有 PM2.5 时按 HJ633 表1
    /// 反算 AQI，档位边界与 `air_text` 同值；结果与等级必须落同一档。
    #[test]
    fn pm25_反算aqi档位与等级一致() {
        // 边界（含上下沿）
        assert_eq!(pm25_to_aqi(0.0), 0.0);
        assert_eq!(pm25_to_aqi(35.0), 50.0);
        assert_eq!(pm25_to_aqi(75.0), 100.0);
        assert_eq!(pm25_to_aqi(115.0), 150.0);
        assert_eq!(pm25_to_aqi(150.0), 200.0);
        assert_eq!(pm25_to_aqi(250.0), 300.0);
        assert_eq!(pm25_to_aqi(350.0), 400.0);
        assert_eq!(pm25_to_aqi(500.0), 500.0);
        // 段内线性：35..75 的中点 55 → 75
        assert_eq!(pm25_to_aqi(55.0), 75.0);
        // 每个分界的等级与 AQI 等级同档（air_text 的边界值 ±0.1 不跨档）
        for (pm, want) in [(34.9, "优"), (35.1, "良"), (74.9, "良"), (75.1, "轻度污染")] {
            assert_eq!(air_text(pm), want, "pm={pm}");
            assert_eq!(aqi_text(pm25_to_aqi(pm)), want, "pm={pm} 反算 AQI 跨档了");
        }
        // 缺数据 / 脏数据
        assert_eq!(pm25_to_aqi(-1.0), -1.0);
        assert_eq!(pm25_to_aqi(f64::NAN), -1.0);
    }

    /// 老缓存没有 `aqi` 字段 → -1（不能读成 0 = 优）
    #[test]
    fn 老缓存缺aqi读成负一() {
        let s: WeatherSnap = serde_json::from_str(
            r#"{"city":"杭州","lat":30.0,"lon":120.0,"temp":21.0,"code":0,"pm25":12.0,
                "air":"良","text":"晴","humidity":40,"days":[],"at":1,"src":"manual"}"#,
        )
        .unwrap();
        assert_eq!(s.aqi, -1.0);
        assert_eq!(s.air, "良");
    }

    /// 2026-11-14 实测的镜像返回（sha256 396597F8…；完整原始响应未入库，
    /// 此处只保留下方测试内嵌的三日字段）。钉死三日解析，防字段名漂移。
    #[test]
    fn parse_days_三日_fixture() {
        let daily = serde_json::from_str::<serde_json::Value>(
            r#"{"weather_code":[81,51,51],
                "temperature_2m_max":[21.3,20.1,19.2],
                "temperature_2m_min":[16.6,14.6,12.0]}"#,
        )
        .unwrap();
        let days = parse_days(&daily);
        assert_eq!(days.len(), 3);
        assert_eq!(days[0].label, "今天");
        assert_eq!(days[1].label, "明天");
        assert_eq!(days[2].label, "后天");
        assert_eq!(days[0].code, 81);
        assert_eq!(days[2].code, 51);
        assert!((days[0].hi - 21.3).abs() < 1e-9);
        assert!((days[1].lo - 14.6).abs() < 1e-9);
    }

    /// 预报源失败时保留上一次好值：2026-11-14 现场 `days:[]` 覆盖缓存导致卡面长期空
    #[test]
    fn 预报失败保留旧三日() {
        fn snap(days: Vec<DayOut>) -> WeatherSnap {
            WeatherSnap { days, ..Default::default() }
        }
        fn day(label: &str, hi: f64) -> DayOut {
            DayOut { label: label.to_owned(), code: 3, hi, lo: hi - 5.0 }
        }
        let old = snap(vec![day("今天", 21.0), day("明天", 20.0), day("后天", 19.0)]);

        let mut new = snap(Vec::new());
        assert!(merge_missing_days(&mut new, Some(&old)));
        assert_eq!(new.days.len(), 3, "应沿用旧三日");
        assert_eq!(new.days[2].label, "后天");

        // 已有预报时不覆盖
        assert!(!merge_missing_days(&mut new, Some(&old)));
        // 旧值也空时保持空（卡面走「预报暂不可用」）
        let mut empty = snap(Vec::new());
        assert!(!merge_missing_days(&mut empty, None));
        assert!(empty.days.is_empty());
    }

    /// 主域排第一（恢复后自动回主域），镜像只做回退
    #[test]
    fn 预报源顺序_主域优先() {
        assert_eq!(FORECAST_HOSTS[0], "https://api.open-meteo.com");
        assert_eq!(FORECAST_HOSTS.len(), 2);
        assert!(FORECAST_HOSTS[1].contains("historical-forecast-api"));
    }

    fn fake_place(city: &str, lat: f64, lon: f64) -> Place {
        Place {
            label: format!("{city} · 测试省"),
            city: city.into(),
            region: "测试省".into(),
            country: "中国".into(),
            lat,
            lon,
        }
    }

    #[test]
    fn apply_named_place_atomically_replaces_city_coords_and_clears_old_wxid() {
        let mut cfg = crate::config::Config::default();
        cfg.settings.weather_city = "旧城".into();
        cfg.settings.weather_lat = Some(10.0);
        cfg.settings.weather_lon = Some(20.0);
        cfg.settings.weather_wxid = Some("101999999".into());
        let hz = fake_place("杭州", 30.25, 120.17);
        apply_place_to_config(&mut cfg, &hz);
        assert_eq!(cfg.settings.weather_city, "杭州");
        assert_eq!(cfg.settings.weather_lat, Some(30.25));
        assert_eq!(cfg.settings.weather_lon, Some(120.17));
        assert_eq!(cfg.settings.weather_wxid, None, "旧 wxid 必须清掉，避免旧城市代码串新坐标");
        let loc = WeatherLocation::from_config(&cfg);
        assert_eq!(loc, WeatherLocation::from_place(&hz));
        // 序列化往返保持坐标 bit 精确，代次地点键仍相等。
        let json = serde_json::to_string(&cfg.settings).unwrap();
        let back: crate::config::Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(WeatherLocation::from_config(&crate::config::Config { settings: back, ..Default::default() }), loc);
    }

    #[test]
    fn apply_auto_clears_city_both_coordinates_and_wxid() {
        let mut cfg = crate::config::Config::default();
        cfg.settings.weather_city = "杭州".into();
        cfg.settings.weather_lat = Some(30.25);
        cfg.settings.weather_lon = Some(120.17);
        cfg.settings.weather_wxid = Some("101210101".into());
        apply_auto_to_config(&mut cfg);
        assert!(cfg.settings.weather_city.is_empty());
        assert_eq!(cfg.settings.weather_lat, None);
        assert_eq!(cfg.settings.weather_lon, None);
        assert_eq!(cfg.settings.weather_wxid, None);
        assert_eq!(WeatherLocation::from_config(&cfg), WeatherLocation::Auto);
    }

    #[test]
    fn search_outcomes_distinguish_success_no_result_and_failure_with_fake_responses() {
        let hz = fake_place("杭州", 30.25, 120.17);
        assert_eq!(
            classify_search_results(Ok(vec![hz.clone()]), Err("备用也没网".into())),
            SearchOutcome::Found(vec![hz.clone()])
        );
        let sh = fake_place("绍兴", 30.0, 120.58);
        assert_eq!(
            classify_search_results(Err("主源断网".into()), Ok(vec![sh.clone()])),
            SearchOutcome::Found(vec![sh.clone()])
        );
        assert_eq!(
            classify_search_results(Ok(vec![]), Ok(vec![])),
            SearchOutcome::NoResults
        );
        assert_eq!(
            classify_search_results(Ok(vec![]), Ok(vec![])),
            SearchOutcome::NoResults
        );
        let failed = classify_search_results(Err("主源断网".into()), Err("备用断网".into()));
        assert!(matches!(failed, SearchOutcome::Failed(e) if e.contains("主源断网") && e.contains("备用断网")));
        let partial = classify_search_results(Ok(vec![]), Err("备用超时".into()));
        assert!(matches!(partial, SearchOutcome::Failed(_)), "不能把备用不可达误报成查无结果");
        assert_eq!(search_places("   "), SearchOutcome::NoResults, "空查询本地直接无结果，不联网");
    }

    #[test]
    fn location_identity_and_forecast_merge_never_cross_city() {
        let mut old_cfg = crate::config::Config::default();
        old_cfg.settings.weather_city = "杭州".into();
        old_cfg.settings.weather_lat = Some(30.25);
        old_cfg.settings.weather_lon = Some(120.17);
        let old_loc = WeatherLocation::from_config(&old_cfg);
        let old_snap = WeatherSnap {
            city: "杭州".into(), lat: 30.25, lon: 120.17, src: "manual".into(),
            days: vec![DayOut { label: "今天".into(), code: 1, hi: 20.0, lo: 10.0 }],
            ..Default::default()
        };
        assert!(old_loc.matches_snapshot(&old_snap));
        let new_loc = WeatherLocation::from_place(&fake_place("绍兴", 30.0, 120.58));
        assert!(!new_loc.matches_snapshot(&old_snap), "旧城市快照不能冒充新地点");
        let mut fresh = WeatherSnap { city: "绍兴".into(), lat: 30.0, lon: 120.58, src: "manual".into(), ..Default::default() };
        let old_for_new = new_loc.matches_snapshot(&old_snap).then_some(&old_snap);
        assert!(!merge_missing_days(&mut fresh, old_for_new), "换城不得沿用旧城市预测");
        assert!(fresh.days.is_empty());
        let auto = WeatherSnap { src: "ip".into(), city: "温州".into(), ..Default::default() };
        assert!(WeatherLocation::Auto.matches_snapshot(&auto));
        assert!(!new_loc.matches_snapshot(&auto));
    }
}
