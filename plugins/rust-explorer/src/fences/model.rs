//! Data model, pure-text config persistence (`fences.conf`), and organize snapshot storage.
use std::{
    env, fs,
    path::{Path, PathBuf},
};
use winrust_common::t;

pub const CONFIG_VERSION: u32 = 1;
const SNAPSHOT_SEP: &str = "\n===WINRUST_FENCES_SNAPSHOT_V1===\n";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct GlobalOpts {
    pub auto_classify: bool,
    pub double_click_hide: bool,
    pub locked_all: bool,
    pub snap_enabled: bool,
    pub roll_hover: bool,
}

impl Default for GlobalOpts {
    fn default() -> Self {
        Self {
            auto_classify: false,
            double_click_hide: false,
            locked_all: false,
            snap_enabled: true,
            roll_hover: true,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum FenceKind {
    Virtual,
    Portal(PathBuf),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum RuleCat {
    Folders,
    Apps,
    Docs,
    Images,
    Media,
    Archives,
    Other,
}

pub const ALL_CATS: [RuleCat; 7] = [
    RuleCat::Folders,
    RuleCat::Apps,
    RuleCat::Docs,
    RuleCat::Images,
    RuleCat::Media,
    RuleCat::Archives,
    RuleCat::Other,
];

impl RuleCat {
    pub fn code(self) -> &'static str {
        match self {
            RuleCat::Folders => "folders",
            RuleCat::Apps => "apps",
            RuleCat::Docs => "docs",
            RuleCat::Images => "images",
            RuleCat::Media => "media",
            RuleCat::Archives => "archives",
            RuleCat::Other => "other",
        }
    }

    pub fn from_code(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "folders" => Some(RuleCat::Folders),
            "apps" => Some(RuleCat::Apps),
            "docs" => Some(RuleCat::Docs),
            "images" => Some(RuleCat::Images),
            "media" => Some(RuleCat::Media),
            "archives" => Some(RuleCat::Archives),
            "other" => Some(RuleCat::Other),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            RuleCat::Folders => t!("Папки", "Folders", ja: "フォルダー", pt: "Pastas", zh: "文件夹"),
            RuleCat::Apps => t!("Приложения и ярлыки", "Apps & Shortcuts", ja: "アプリとショートカット", pt: "Apps e atalhos", zh: "应用与快捷方式"),
            RuleCat::Docs => t!("Документы", "Documents", ja: "ドキュメント", pt: "Documentos", zh: "文档"),
            RuleCat::Images => t!("Изображения", "Images", ja: "画像", pt: "Imagens", zh: "图片"),
            RuleCat::Media => t!("Видео и музыка", "Media", ja: "メディア", pt: "Mídia", zh: "影音"),
            RuleCat::Archives => t!("Архивы", "Archives", ja: "アーカイブ", pt: "Arquivos compactados", zh: "压缩包"),
            RuleCat::Other => t!("Другое", "Other", ja: "その他", pt: "Outros", zh: "其他文件"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SortMode {
    #[default]
    Manual,
    Name,
    Date,
    Size,
    Type,
}

impl SortMode {
    pub fn code(self) -> &'static str {
        match self {
            SortMode::Manual => "manual",
            SortMode::Name => "name",
            SortMode::Date => "date",
            SortMode::Size => "size",
            SortMode::Type => "type",
        }
    }

    pub fn from_code(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "name" => SortMode::Name,
            "date" => SortMode::Date,
            "size" => SortMode::Size,
            "type" => SortMode::Type,
            _ => SortMode::Manual,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SortMode::Manual => t!("Вручную", "Manual", ja: "手動", pt: "Manual", zh: "手动"),
            SortMode::Name => t!("По имени", "Name", ja: "名前", pt: "Nome", zh: "名称"),
            SortMode::Date => t!("По дате", "Date modified", ja: "更新日時", pt: "Data", zh: "日期"),
            SortMode::Size => t!("По размеру", "Size", ja: "サイズ", pt: "Tamanho", zh: "大小"),
            SortMode::Type => t!("По типу", "Type", ja: "種類", pt: "Tipo", zh: "类型"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ViewMode {
    #[default]
    Icons,
    List,
}

impl ViewMode {
    pub fn code(self) -> &'static str {
        match self {
            ViewMode::Icons => "icons",
            ViewMode::List => "list",
        }
    }

    pub fn from_code(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "list" => ViewMode::List,
            _ => ViewMode::Icons,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ViewMode::Icons => t!("Значки", "Icons", ja: "アイコン", pt: "Ícones", zh: "图标视图"),
            ViewMode::List => t!("Список", "List", ja: "一覧", pt: "Lista", zh: "列表视图"),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FenceStyle {
    /// Custom background color as Win32 COLORREF (0x00BBGGRR); None = follow current WinRust theme.
    pub bg: Option<u32>,
    /// Custom title bar color as Win32 COLORREF (0x00BBGGRR); None = derived from bg / theme.
    pub title_bg: Option<u32>,
    /// Content area opacity 0..=100.
    pub opacity: u8,
    /// Title bar opacity 0..=100.
    pub title_opacity: u8,
    /// Optional per-fence icon scale percentage (75, 85, 100, 125). None = follow desktop_scale().
    pub icon_scale: Option<u8>,
}

impl Default for FenceStyle {
    fn default() -> Self {
        Self {
            bg: None,
            title_bg: None,
            opacity: 48,
            title_opacity: 62,
            icon_scale: None,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Fence {
    pub id: u32,
    pub title: String,
    pub kind: FenceKind,
    /// Position relative to desk::origin() (primary monitor work-area top-left).
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub rolled: bool,
    pub locked: bool,
    pub sort: SortMode,
    pub view: ViewMode,
    pub style: FenceStyle,
    pub rules: Vec<RuleCat>,
    pub custom_exts: Vec<String>,
    /// Item keys for Virtual fences, matching `Row.name` (filename for user desktop, full path for public desktop, `BIN`).
    pub items: Vec<String>,
}

impl Fence {
    pub fn new_virtual(id: u32, title: String, x: i32, y: i32, w: i32, h: i32) -> Self {
        Self {
            id,
            title,
            kind: FenceKind::Virtual,
            x,
            y,
            w,
            h,
            rolled: false,
            locked: false,
            sort: SortMode::Manual,
            view: ViewMode::Icons,
            style: FenceStyle::default(),
            rules: Vec::new(),
            custom_exts: Vec::new(),
            items: Vec::new(),
        }
    }

    pub fn new_portal(id: u32, title: String, dir: PathBuf, x: i32, y: i32, w: i32, h: i32) -> Self {
        Self {
            id,
            title,
            kind: FenceKind::Portal(dir),
            x,
            y,
            w,
            h,
            rolled: false,
            locked: false,
            sort: SortMode::Name,
            view: ViewMode::Icons,
            style: FenceStyle::default(),
            rules: Vec::new(),
            custom_exts: Vec::new(),
            items: Vec::new(),
        }
    }

    pub fn is_portal(&self) -> bool {
        matches!(self.kind, FenceKind::Portal(_))
    }

    pub fn portal_dir(&self) -> Option<&Path> {
        match &self.kind {
            FenceKind::Portal(p) => Some(p.as_path()),
            FenceKind::Virtual => None,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FenceStore {
    pub version: u32,
    pub next_id: u32,
    pub opts: GlobalOpts,
    pub fences: Vec<Fence>,
}

impl Default for FenceStore {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            next_id: 1,
            opts: GlobalOpts::default(),
            fences: Vec::new(),
        }
    }
}

impl FenceStore {
    pub fn alloc_id(&mut self) -> u32 {
        let mut id = self.next_id.max(1);
        while self.fences.iter().any(|f| f.id == id) {
            id = id.checked_add(1).unwrap_or(1);
        }
        self.next_id = id.checked_add(1).unwrap_or(1);
        id
    }

    pub fn find(&self, id: u32) -> Option<&Fence> {
        self.fences.iter().find(|f| f.id == id)
    }

    pub fn find_mut(&mut self, id: u32) -> Option<&mut Fence> {
        self.fences.iter_mut().find(|f| f.id == id)
    }
}

pub fn config_path() -> PathBuf {
    PathBuf::from(env::var_os("APPDATA").unwrap_or_default()).join(r"rust-explorer\fences.conf")
}

pub fn snapshot_path() -> PathBuf {
    PathBuf::from(env::var_os("APPDATA").unwrap_or_default()).join(r"rust-explorer\fences-snapshot.txt")
}

fn color_to_hex(c: u32) -> String {
    format!("{:02X}{:02X}{:02X}", c & 0xFF, (c >> 8) & 0xFF, (c >> 16) & 0xFF)
}

fn hex_to_color(s: &str) -> Option<u32> {
    let s = s.trim().trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(s, 16).ok()?;
    let (r, g, b) = ((v >> 16) & 0xFF, (v >> 8) & 0xFF, v & 0xFF);
    Some(r | (g << 8) | (b << 16))
}

fn escape_line(s: &str) -> String {
    s.replace(['\r', '\n'], " ")
}

pub fn serialize(store: &FenceStore) -> String {
    let mut out = String::new();
    out.push_str(&format!("version={}\nnext_id={}\n\n", CONFIG_VERSION, store.next_id.max(1)));
    out.push_str("[global]\n");
    out.push_str(&format!("auto_classify={}\n", store.opts.auto_classify as u8));
    out.push_str(&format!("double_click_hide={}\n", store.opts.double_click_hide as u8));
    out.push_str(&format!("locked_all={}\n", store.opts.locked_all as u8));
    out.push_str(&format!("snap_enabled={}\n", store.opts.snap_enabled as u8));
    out.push_str(&format!("roll_hover={}\n", store.opts.roll_hover as u8));

    for f in &store.fences {
        out.push_str("\n[fence]\n");
        out.push_str(&format!("id={}\n", f.id));
        out.push_str(&format!("title={}\n", escape_line(&f.title)));
        match &f.kind {
            FenceKind::Virtual => out.push_str("kind=virtual\n"),
            FenceKind::Portal(p) => {
                out.push_str("kind=portal\n");
                out.push_str(&format!("portal_path={}\n", escape_line(&p.to_string_lossy())));
            }
        }
        out.push_str(&format!("rect={},{},{},{}\n", f.x, f.y, f.w, f.h));
        out.push_str(&format!("rolled={}\n", f.rolled as u8));
        out.push_str(&format!("locked={}\n", f.locked as u8));
        out.push_str(&format!("sort={}\n", f.sort.code()));
        out.push_str(&format!("view={}\n", f.view.code()));
        if let Some(bg) = f.style.bg {
            out.push_str(&format!("bg={}\n", color_to_hex(bg)));
        }
        if let Some(tb) = f.style.title_bg {
            out.push_str(&format!("title_bg={}\n", color_to_hex(tb)));
        }
        out.push_str(&format!("opacity={}\n", f.style.opacity.min(100)));
        out.push_str(&format!("title_opacity={}\n", f.style.title_opacity.min(100)));
        if let Some(sc) = f.style.icon_scale {
            out.push_str(&format!("icon_scale={sc}\n"));
        }
        if !f.rules.is_empty() {
            let r: Vec<&str> = f.rules.iter().map(|c| c.code()).collect();
            out.push_str(&format!("rules={}\n", r.join(",")));
        }
        if !f.custom_exts.is_empty() {
            out.push_str(&format!("custom_exts={}\n", f.custom_exts.join(",")));
        }
        if !f.is_portal() {
            for item in &f.items {
                if !item.is_empty() {
                    out.push_str(&format!("item={}\n", escape_line(item)));
                }
            }
        }
    }
    out
}

fn parse_bool(s: &str, default: bool) -> bool {
    match s.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => true,
        "0" | "false" | "no" | "off" => false,
        _ => default,
    }
}

pub fn parse(text: &str) -> FenceStore {
    let mut store = FenceStore::default();
    #[derive(PartialEq, Eq)]
    enum Sec {
        Root,
        Global,
        Fence,
    }
    let mut sec = Sec::Root;
    let mut cur: Option<Fence> = None;
    let mut has_title = false;

    let finish_fence = |cur: &mut Option<Fence>, has_title: &mut bool, store: &mut FenceStore| {
        if let Some(mut f) = cur.take() {
            if f.id == 0 || store.fences.iter().any(|x| x.id == f.id) {
                f.id = store.alloc_id();
            }
            f.w = f.w.max(160);
            f.h = f.h.max(90);
            if !*has_title {
                f.title = match &f.kind {
                    FenceKind::Portal(p) => p
                        .file_name()
                        .map_or_else(|| p.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned()),
                    FenceKind::Virtual => format!("Box {}", f.id),
                };
            }
            store.next_id = store.next_id.max(f.id.checked_add(1).unwrap_or(1));
            store.fences.push(f);
        }
        *has_title = false;
    };

    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if trimmed == "[global]" {
            finish_fence(&mut cur, &mut has_title, &mut store);
            sec = Sec::Global;
            continue;
        }
        if trimmed == "[fence]" {
            finish_fence(&mut cur, &mut has_title, &mut store);
            sec = Sec::Fence;
            has_title = false;
            cur = Some(Fence::new_virtual(0, String::new(), 24, 24, 340, 240));
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let k = k.trim();
        match sec {
            Sec::Root => match k {
                "version" => {
                    if let Ok(ver) = v.trim().parse::<u32>() {
                        store.version = ver;
                    }
                }
                "next_id" => {
                    if let Ok(nid) = v.trim().parse::<u32>() {
                        store.next_id = nid.max(1);
                    }
                }
                _ => {}
            },
            Sec::Global => match k {
                "auto_classify" => store.opts.auto_classify = parse_bool(v, store.opts.auto_classify),
                "double_click_hide" => store.opts.double_click_hide = parse_bool(v, store.opts.double_click_hide),
                "locked_all" => store.opts.locked_all = parse_bool(v, store.opts.locked_all),
                "snap_enabled" => store.opts.snap_enabled = parse_bool(v, store.opts.snap_enabled),
                "roll_hover" => store.opts.roll_hover = parse_bool(v, store.opts.roll_hover),
                _ => {}
            },
            Sec::Fence => {
                let Some(f) = cur.as_mut() else { continue };
                match k {
                    "id" => {
                        if let Ok(id) = v.trim().parse::<u32>() {
                            f.id = id;
                        }
                    }
                    "title" => {
                        f.title = v.to_string();
                        has_title = true;
                    }
                    "kind" => {
                        if v.trim().eq_ignore_ascii_case("portal") {
                            if !f.is_portal() {
                                f.kind = FenceKind::Portal(PathBuf::new());
                            }
                        } else {
                            f.kind = FenceKind::Virtual;
                        }
                    }
                    "portal_path" => {
                        let p = PathBuf::from(v.trim());
                        f.kind = FenceKind::Portal(p);
                    }
                    "rect" => {
                        let nums: Vec<i32> = v.split(',').filter_map(|p| p.trim().parse().ok()).collect();
                        if let [x, y, w, h] = nums[..] {
                            f.x = x;
                            f.y = y;
                            f.w = w;
                            f.h = h;
                        }
                    }
                    "rolled" => f.rolled = parse_bool(v, false),
                    "locked" => f.locked = parse_bool(v, false),
                    "sort" => f.sort = SortMode::from_code(v),
                    "view" => f.view = ViewMode::from_code(v),
                    "bg" => f.style.bg = hex_to_color(v),
                    "title_bg" => f.style.title_bg = hex_to_color(v),
                    "opacity" => {
                        if let Ok(o) = v.trim().parse::<u8>() {
                            f.style.opacity = o.min(100);
                        }
                    }
                    "title_opacity" => {
                        if let Ok(o) = v.trim().parse::<u8>() {
                            f.style.title_opacity = o.min(100);
                        }
                    }
                    "icon_scale" => {
                        if let Ok(s) = v.trim().parse::<u8>() {
                            if [75, 85, 100, 125].contains(&s) {
                                f.style.icon_scale = Some(s);
                            }
                        }
                    }
                    "rules" => {
                        f.rules = v.split(',').filter_map(RuleCat::from_code).collect();
                    }
                    "custom_exts" => {
                        f.custom_exts = normalize_exts(v);
                    }
                    "item" => {
                        let item = v.to_string();
                        if !item.is_empty() && !f.items.iter().any(|x| x.eq_ignore_ascii_case(&item)) {
                            f.items.push(item);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    finish_fence(&mut cur, &mut has_title, &mut store);
    // Drop invalid portals with empty path.
    store.fences.retain(|f| match &f.kind {
        FenceKind::Portal(p) => !p.as_os_str().is_empty(),
        FenceKind::Virtual => true,
    });
    store
}

pub fn normalize_exts(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in raw.split([',', ';', ' ']) {
        let e = part.trim().trim_start_matches('.').to_ascii_lowercase();
        if !e.is_empty() && !out.contains(&e) {
            out.push(e);
        }
    }
    out
}

pub fn atomic_write(path: &Path, content: &str) -> std::io::Result<()> {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p)?;
    }
    let tmp = path.with_extension("conf.tmp");
    fs::write(&tmp, content)?;
    // Never truncate the last good snapshot if Windows refuses replacement.
    if let Err(err) = fs::write(&tmp, content).and_then(|_| fs::rename(&tmp, path)) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

pub fn load_store() -> FenceStore {
    let p = config_path();
    fs::read_to_string(p).map(|s| parse(&s)).unwrap_or_default()
}

pub fn save_store(store: &FenceStore) {
    let _ = atomic_write(&config_path(), &serialize(store));
}

pub fn save_snapshot(icons_path: &Path, dest: &Path, fences_conf: &str) -> std::io::Result<()> {
    let icons_txt = match fs::read_to_string(icons_path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let body = format!("{icons_txt}{SNAPSHOT_SEP}{fences_conf}");
    atomic_write(dest, &body)
}

pub fn load_snapshot() -> Option<(String, String)> {
    let text = fs::read_to_string(snapshot_path()).ok()?;
    let (icons, fences) = text.split_once(SNAPSHOT_SEP)?;
    Some((icons.to_string(), fences.to_string()))
}

pub fn has_snapshot() -> bool {
    snapshot_path().is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_config_with_unicode_and_portals() {
        let mut store = FenceStore::default();
        store.opts = GlobalOpts {
            auto_classify: true,
            double_click_hide: false,
            locked_all: true,
            snap_enabled: false,
            roll_hover: true,
        };
        let id1 = store.alloc_id();
        let mut f1 = Fence::new_virtual(id1, "常用应用 & 工具".into(), 20, 40, 360, 260);
        f1.rolled = true;
        f1.locked = true;
        f1.sort = SortMode::Date;
        f1.view = ViewMode::List;
        f1.style = FenceStyle {
            bg: Some(0x0011_2233), // R=33, G=22, B=11
            title_bg: Some(0x00AA_BBCC),
            opacity: 65,
            title_opacity: 88,
            icon_scale: Some(85),
        };
        f1.rules = vec![RuleCat::Apps, RuleCat::Folders];
        f1.custom_exts = vec!["rs".into(), "toml".into()];
        f1.items = vec![
            "笔记.txt".into(),
            r"C:\Users\Public\Desktop\Steam.lnk".into(),
            "::{645FF040-5081-101B-9F08-00AA002F954E}".into(),
        ];
        store.fences.push(f1);

        let id2 = store.alloc_id();
        let f2 = Fence::new_portal(id2, "Downloads".into(), PathBuf::from(r"D:\我的 下载"), -1200, 10, 400, 300);
        store.fences.push(f2);

        let raw = serialize(&store);
        let parsed = parse(&raw);
        assert_eq!(parsed, store);
    }

    #[test]
    fn empty_fence_title_round_trips_cleanly() {
        let mut store = FenceStore::default();
        let id = store.alloc_id();
        store.fences.push(Fence::new_virtual(id, String::new(), 10, 10, 300, 200));
        let raw = serialize(&store);
        assert!(raw.contains("title=\n"));
        let parsed = parse(&raw);
        assert_eq!(parsed.fences.len(), 1);
        assert_eq!(parsed.fences[0].title, "");
    }

    #[test]
    fn corrupt_lines_and_defaults_are_tolerated() {
        let raw = "
# comment
version=99
bad_line_without_eq
[global]
auto_classify=yes
unknown=123
[fence]
id=0
rect=10,20,50,10
opacity=200
icon_scale=99
custom_exts=.RS, .Toml ; py
item=a.txt
item=A.TXT
[fence]
kind=portal
portal_path=
";
        let store = parse(raw);
        assert!(store.opts.auto_classify);
        assert!(!store.opts.double_click_hide);
        assert_eq!(store.fences.len(), 1);
        let f = &store.fences[0];
        assert_eq!(f.id, 1);
        assert_eq!((f.w, f.h), (160, 90));
        assert_eq!(f.style.opacity, 100);
        assert_eq!(f.style.icon_scale, None);
        assert_eq!(f.custom_exts, vec!["rs", "toml", "py"]);
        assert_eq!(f.items, vec!["a.txt"]);
    }

    #[test]
    fn id_wrap_skips_zero_and_occupied_ids() {
        let mut store = parse("[fence]\nid=1\n[fence]\nid=4294967295\n[fence]\nid=4294967295\n");
        assert_eq!(store.fences[2].id, 2);
        store.next_id = u32::MAX;
        assert_eq!(store.alloc_id(), 3);
        assert_eq!(store.next_id, 4);
    }

    #[test]
    fn snapshot_round_trip_in_temp_dir() {
        let dir = env::temp_dir().join(format!("rx-fence-snap-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let icons = "0\t0\ta.txt\n88\t0\tb.txt\n";
        let conf = serialize(&FenceStore::default());
        let path = dir.join("snap.txt");
        let positions = dir.join("desktop-icons.txt");
        save_snapshot(&positions, &path, &conf).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), format!("{SNAPSHOT_SEP}{conf}"));
        fs::write(&positions, icons).unwrap();
        save_snapshot(&positions, &path, &conf).unwrap();
        // A reader may allow writes but deny replacement. Do not overwrite in place.
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
        let reader = fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE).open(&path).unwrap();
        assert!(save_snapshot(&positions, &path, "changed").is_err());
        drop(reader);
        assert!(!path.with_extension("conf.tmp").exists());
        fs::write(&positions, [0xff]).unwrap();
        assert!(save_snapshot(&positions, &path, &conf).is_err());
        // A failed read must leave the last usable snapshot intact.
        let text = fs::read_to_string(&path).unwrap();
        let (a, b) = text.split_once(SNAPSHOT_SEP).unwrap();
        assert_eq!(a, icons);
        assert_eq!(b, conf);
        let _ = fs::remove_dir_all(&dir);
    }
}
