use crate::config::Config;
use crate::win;
use anyhow::{Context, Result, anyhow, bail};
use chrono::{Datelike, Local, NaiveTime, Timelike};
use rand::seq::SliceRandom;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Style {
    Anime,
    Minimalism,
}

impl Style {
    pub fn as_str(self) -> &'static str {
        match self {
            Style::Anime => "anime",
            Style::Minimalism => "minimalism",
        }
    }
    pub fn from_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("anime") { Style::Anime } else { Style::Minimalism }
    }
    pub fn categories(self) -> &'static str {
        // Wallhaven 3-digit categories: general / anime / people
        match self {
            Style::Anime => "010",
            Style::Minimalism => "100",
        }
    }
    pub fn toggled(self) -> Self {
        match self { Style::Anime => Style::Minimalism, Style::Minimalism => Style::Anime }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: String,
    pub style: String,
    pub page: String,
    pub file: String,
    pub date: String,
    #[serde(default)]
    pub category: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct StateFile {
    #[serde(default)]
    pub order: Vec<String>,
    #[serde(default)]
    pub current: String,
    #[serde(default, rename = "lastRotatedDate")]
    pub last_rotated_date: String,
    #[serde(default, rename = "updatedAt")]
    pub updated_at: String,
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub id: String,
    pub path: String,
    pub url: String,
    pub resolution: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PoolItem {
    pub id: String,
    pub style: String,
    pub page: String,
    pub file: String, // filename inside cache dir
    pub resolution: String,
}

pub struct Engine {
    pub cfg: Config,
    pool_lock: Mutex<()>,
}

impl Engine {
    pub fn new(cfg: Config) -> Self {
        Self { cfg, pool_lock: Mutex::new(()) }
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.cfg.data_dir.join("cache")
    }

    pub fn pool_index_path(&self) -> PathBuf {
        self.cache_dir().join("pool-index.json")
    }

    pub fn load_history(&self) -> Vec<HistoryEntry> {
        let p = self.cfg.data_dir.join("history.json");
        std::fs::read_to_string(&p)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save_history(&self, mut history: Vec<HistoryEntry>) -> Result<()> {
        if history.len() > 200 {
            let drop_n = history.len() - 200;
            history.drain(0..drop_n);
        }
        let tmp = self.cfg.data_dir.join("history.json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(&history)?)?;
        std::fs::rename(tmp, self.cfg.data_dir.join("history.json"))?;
        Ok(())
    }

    pub fn today_str(&self) -> String {
        Local::now().date_naive().format("%Y-%m-%d").to_string()
    }

    pub fn daily_style_for_today(&self) -> Style {
        // Match original script: even ordinal -> anime, odd -> minimalism
        if Local::now().date_naive().ordinal() % 2 == 0 { Style::Anime } else { Style::Minimalism }
    }

    pub fn load_pool(&self) -> Vec<PoolItem> {
        std::fs::read_to_string(self.pool_index_path())
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<PoolItem>>(&s).ok())
            .unwrap_or_default()
            .into_iter()
            .filter(|it| self.cache_dir().join(&it.file).exists())
            .collect()
    }

    pub fn save_pool(&self, items: &[PoolItem]) -> Result<()> {
        std::fs::create_dir_all(self.cache_dir())?;
        let tmp = self.cache_dir().join("pool-index.json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(items)?)?;
        std::fs::rename(tmp, self.pool_index_path())?;
        Ok(())
    }

    fn seen_ids(&self, history: &[HistoryEntry]) -> HashSet<String> {
        let mut ids: HashSet<String> = history.iter().rev().take(100).map(|h| h.id.clone()).collect();
        // Also treat cached pool items as "seen" so random / daily doesn't hand you the exact cached one
        // unless pool is all that's available; pool items are appended to history when applied anyway.
        if let Ok(rd) = std::fs::read_dir(&self.cfg.data_dir) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if name.starts_with("wallhaven-") {
                    if let Some(stem) = name.strip_prefix("wallhaven-") {
                        if let Some((id, _)) = stem.split_once('.') {
                            ids.insert(id.to_string());
                        }
                    }
                }
            }
        }
        ids
    }

    pub fn fetch_candidates(&self, style: Style, max_pages: u32) -> Result<Vec<Candidate>> {
        let history = self.load_history();
        let seen = self.seen_ids(&history);
        let mut out: Vec<Candidate> = Vec::new();
        let mut seen_batch: HashSet<String> = HashSet::new();
        for page in 1..=max_pages {
            let q = if style == Style::Minimalism { "minimalism" } else { "" };
            let query = format!(
                "categories={}&purity=100&sorting=toplist&topRange=1y&atleast=3840x2160&ratios=16x9&page={}{}",
                style.categories(), page,
                if q.is_empty() { String::new() } else { format!("&q={}", url_encode(q)) }
            );
            let api = format!("https://wallhaven.cc/api/v1/search?{query}");
            let raw = win::fetch_bytes(&api, 25000, 2 * 1024 * 1024)?;
            let val: serde_json::Value = serde_json::from_slice(&raw)?;
            let items = val.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default();
            if items.is_empty() { break; }
            for it in items {
                let id = it.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string();
                let purity = it.get("purity").and_then(|x| x.as_str()).unwrap_or("");
                let cat = it.get("category").and_then(|x| x.as_str()).unwrap_or("");
                let path = it.get("path").and_then(|x| x.as_str()).unwrap_or("").to_string();
                let page_url = it.get("url").and_then(|x| x.as_str()).unwrap_or("").to_string();
                let res = it.get("resolution").and_then(|x| x.as_str()).unwrap_or("").to_string();
                if id.is_empty() || purity != "sfw" { continue; }
                if !url_ok(&path) { continue; }
                // Verify category matches request (strict filter, avoids mislabeled tags)
                if style == Style::Anime && cat != "anime" { continue; }
                if seen.contains(&id) || !seen_batch.insert(id.clone()) { continue; }
                out.push(Candidate { id, path, url: page_url, resolution: res });
            }
            // Return page 1 fresh items if enough; else keep paging
            if out.len() >= 16 {
                break;
            }
        }
        let mut rng = rand::rngs::OsRng;
        out.shuffle(&mut rng);
        Ok(out)
    }

    fn download_candidate(&self, cand: &Candidate, dest_dir: &Path) -> Result<PathBuf> {
        std::fs::create_dir_all(dest_dir)?;
        let ext = Path::new(&cand.path)
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("jpg")
            .to_ascii_lowercase();
        let ext = if ext == "jpeg" { "jpg" } else { ext.as_str() };
        let fname = format!("wallhaven-{}.{}", cand.id, ext);
        let final_path = dest_dir.join(&fname);
        let tmp = dest_dir.join(format!(".tmp-{}.{}", cand.id, ext));
        let data = win::fetch_bytes(&cand.path, 45000, 40 * 1024 * 1024)?;
        if !is_valid_image(&data) {
            bail!("downloaded bytes are not valid PNG/JPG");
        }
        std::fs::write(&tmp, &data)?;
        if std::fs::rename(&tmp, &final_path).is_err() {
            std::fs::copy(&tmp, &final_path)?;
            let _ = std::fs::remove_file(&tmp);
        }
        Ok(final_path)
    }

    /// Download 1 brand new wallpaper (archived to top-level data_dir like original script),
    /// apply it to desktop, update state.json + history.json.
    pub fn daily_update(&self, force: bool, style_override: Option<Style>) -> Result<String> {
        let today = self.today_str();
        let history = self.load_history();
        if !force && history.iter().any(|h| h.date == today) {
            return Ok("already updated today".to_string());
        }
        let style = style_override.unwrap_or_else(|| self.daily_style_for_today());
        let candidates = self.fetch_candidates(style, 5)?;
        if candidates.is_empty() {
            bail!("No new matching {} wallpapers returned", style.as_str());
        }
        let mut last_err = None;
        for cand in candidates.iter().take(8) {
            match self.download_candidate(cand, &self.cfg.data_dir) {
                Ok(path) => {
                    win::apply_wallpaper(&path)?;
                    self.record_applied(cand, &path, style)?;
                    let msg = format!("Wallhaven online applied ({}, {}): {} ({}) {}",
                        style.as_str(), "daily", cand.id, path.file_name().unwrap_or_default().to_string_lossy(), cand.resolution);
                    win::log_line(&format!("{} {}", msg, cand.url));
                    return Ok(msg);
                }
                Err(e) => {
                    win::log_line(&format!("candidate {} failed: {:#}", cand.id, e));
                    last_err = Some(e);
                }
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow!("all candidates failed")))
    }

    /// Apply a local file (from cache pool or archived folder), update state + history.
    pub fn apply_local(&self, path: &Path, style: Style) -> Result<()> {
        win::apply_wallpaper(path)?;
        let fname = path.file_name().and_then(|s| s.to_str()).unwrap_or("").to_string();
        let id = fname.strip_prefix("wallhaven-")
            .and_then(|s| s.split('.').next())
            .unwrap_or("")
            .to_string();
        let mut history = self.load_history();
        // Replace existing entry for same id+today to avoid spamming history when flipping back and forth
        let today = self.today_str();
        history.retain(|h| !(h.id == id && h.date == today));
        history.push(HistoryEntry {
            id: id.clone(),
            style: style.as_str().to_string(),
            page: format!("https://wallhaven.cc/w/{id}"),
            file: path.to_string_lossy().to_string(),
            date: today.clone(),
            category: None,
        });
        self.save_history(history)?;

        // Update state.json compatibly with rotate-wallpaper.ps1
        let sp = self.cfg.data_dir.join("state.json");
        let mut st = std::fs::read_to_string(&sp).ok()
            .and_then(|s| serde_json::from_str::<StateFile>(&s).ok())
            .unwrap_or_default();
        st.current = fname.clone();
        st.last_rotated_date = today;
        st.updated_at = Local::now().to_rfc3339();
        if !fname.is_empty() {
            // If file is in cache, copy to top-level archive too? Keep cache file clean;
            // record only top-level filename in order if archived. Order array expects leaf names in data_dir.
            if path.parent() == Some(self.cfg.data_dir.as_path()) && !st.order.contains(&fname) {
                st.order.push(fname.clone());
            }
        }
        let tmp = self.cfg.data_dir.join("state.json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(&st)?)?;
        let _ = std::fs::rename(tmp, sp);
        win::log_line(&format!("Set wallpaper (native) -> {fname}"));
        Ok(())
    }

    fn record_applied(&self, cand: &Candidate, path: &Path, style: Style) -> Result<()> {
        self.apply_local(path, style)?;
        // apply_local wrote page from id; enrich resolution info in log only. Good.
        let _ = cand;
        Ok(())
    }

    /// Top up local cache pool per style to reach `cfg.pool_target` fresh images.
    pub fn refill_pool(&self, max_downloads_per_call: usize) -> Result<usize> {
        let _guard = self.pool_lock.lock().unwrap();
        std::fs::create_dir_all(self.cache_dir())?;
        let mut pool = self.load_pool();
        let mut added = 0;
        for style in [Style::Minimalism, Style::Anime] {
            let count = pool.iter().filter(|p| p.style == style.as_str()).count();
            let want = self.cfg.pool_target.saturating_sub(count);
            if want == 0 { continue; }
            let want_dl = want.min(max_downloads_per_call.max(1)).min(8);
            let cands = match self.fetch_candidates(style, 3) {
                Ok(c) => c,
                Err(e) => { win::log_line(&format!("refill search failed ({style:?}): {e:#}")); continue; }
            };
            for c in cands.into_iter().take(want_dl) {
                if pool.iter().any(|p| p.id == c.id) { continue; }
                match self.download_candidate(&c, &self.cache_dir()) {
                    Ok(p) => {
                        pool.push(PoolItem {
                            id: c.id, style: style.as_str().to_string(), page: c.url,
                            file: p.file_name().unwrap_or_default().to_string_lossy().to_string(),
                            resolution: c.resolution,
                        });
                        added += 1;
                    }
                    Err(e) => win::log_line(&format!("pool download failed {}: {e:#}", c.id)),
                }
            }
        }
        self.save_pool(&pool)?;
        Ok(added)
    }

    /// Random next from pool (used by tray "随机换一张" and desktop shortcut): prefer fresh pool item.
    pub fn random_next(&self, style: Option<Style>) -> Result<String> {
        let mut pool = self.load_pool();
        if pool.is_empty() {
            // Pool empty: top up a few immediately
            self.refill_pool(8)?;
            pool = self.load_pool();
        }
        if pool.is_empty() {
            return self.daily_update(true, style);
        }
        let history = self.load_history();
        let current_st = self.cfg.data_dir.join("state.json");
        let cur = std::fs::read_to_string(current_st).ok()
            .and_then(|s| serde_json::from_str::<StateFile>(&s).ok())
            .map(|s| s.current)
            .unwrap_or_default();
        let filtered: Vec<PoolItem> = pool.iter().filter(|p| {
            style.map(|s| p.style == s.as_str()).unwrap_or(true)
        }).cloned().collect();
        let non_current: Vec<PoolItem> = filtered.iter().filter(|p| p.file != cur).cloned().collect();
        let mut cands = if non_current.is_empty() { filtered } else { non_current };
        let mut rng = rand::rngs::OsRng;
        cands.shuffle(&mut rng);
        let pick = cands.into_iter().next().unwrap();
        let p = self.cache_dir().join(&pick.file);
        self.apply_local(&p, Style::from_str(&pick.style))?;
        Ok(format!("applied {} ({})", pick.file, pick.resolution))
    }

    /// Should the daemon trigger a daily update right now?
    /// - Fires on/after scheduled time (00:05) if today hasn't been updated yet (handles boot after 00:05,
    ///   sleep over midnight, shutdown before midnight).
    pub fn should_run_daily_now(&self) -> bool {
        let history = self.load_history();
        let today = self.today_str();
        if history.iter().any(|h| h.date == today) {
            return false;
        }
        let now_t = Local::now().time();
        let sched = NaiveTime::parse_from_str(&self.cfg.daily_time, "%H:%M")
            .unwrap_or_else(|_| NaiveTime::from_hms_opt(0, 5, 0).unwrap());
        // If before 00:05 (e.g. 00:01 after midnight), skip until scheduled time passes;
        // else if it's much later in the day (>= 00:05), also skip ONLY if yesterday was already updated and PC was running?
        // Simpler & matches StartWhenAvailable: once today's schedule time has passed and today has no entry, run it.
        now_t >= sched || now_t.hour() < 6
    }
}

fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { out.push(b as char); }
        else { out.push_str(&format!("%{:02X}", b)); }
    }
    out
}

fn url_ok(path: &str) -> bool {
    path.starts_with("https://w.wallhaven.cc/full/")
        || path.starts_with("https://w.wallhaven.cc/")
}

fn is_valid_image(data: &[u8]) -> bool {
    if data.len() < 16 || data.len() > 40 * 1024 * 1024 { return false; }
    data.starts_with(&[0xff, 0xd8, 0xff]) || data.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a])
}

impl Engine {
    /// Generate (and cache on disk) a small 360x202 thumbnail for fast filmstrip preview with tiny RAM.
    pub fn ensure_thumb(&self, pool_item: &PoolItem) -> PathBuf {
        let dir = self.cache_dir().join("thumbs");
        let _ = std::fs::create_dir_all(&dir);
        let stem = pool_item.file.strip_suffix(".png")
            .or_else(|| pool_item.file.strip_suffix(".jpg"))
            .or_else(|| pool_item.file.strip_suffix(".jpeg"))
            .unwrap_or(&pool_item.file);
        let out = dir.join(format!("{stem}-thumb.jpg"));
        if out.exists() {
            return out;
        }
        let src = self.cache_dir().join(&pool_item.file);
        if let Ok(img) = image::open(&src) {
            let thumb = img.thumbnail(384, 216);
            let _ = thumb.save_with_format(&out, image::ImageFormat::Jpeg);
        }
        out
    }
}
