//! 图片解码缓存：Dock 真实图标（PNG 文件路径）、音乐封面 / 壁纸背景（data URL）。
//!
//! 口径：
//! - 解码统一走 `minicard_draw::image`（WIC → 预乘 BGRA），这里只负责「别重复解」和「画进去」。
//! - 缓存是**线程局部**的：主界面只在一个 UI 线程绘制，省掉锁；每个线程第一次解码时会各自
//!   建 WIC factory（见 `minicard_draw::image` 里的 thread_local FACTORY）。
//! - **不缓存 `ID2D1Bitmap1`**：位图是设备相关的（换 `Gfx` / 设备丢失就作废），每次 draw 现建。
//!   16 个 48px 图标一帧的 `CreateBitmap` 在预算内，换来的是不会有跨设备野指针。
//! - 两个缓存都封顶（LRU，命中会把它挪到「最近使用」端）：
//!   - 文件缓存 32 条：key = 规范化路径 + mtime（秒）；
//!   - data URL 缓存 24 条：key = URL 的 64 位 hash + 字节长度（不是整串）。
//!     壁纸 data URL 动辄几 MB，拿整串当 key 等于缓存里除了图还多存一份原文，所以用指纹；
//!     长度一起参与比较，命中率不受影响，顺带把理论上的 hash 碰撞概率再压一层。
//!
//! 失败一律返回 `None` / `false`，不 panic：图片只是装饰，缺一张不应该拖垮整个主界面。

use std::cell::RefCell;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use minicard_draw::image::{self, Image};
use minicard_shell::gfx::Gfx;
use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;

/// 文件图缓存条目上限（Dock 一般十几个图标 + 少量壁纸文件，32 足够）。
const FILE_CACHE_CAP: usize = 32;
/// data URL 缓存条目上限（音乐封面会换歌，壁纸也可能换；24 条封顶防止无限涨）。
const DATA_URL_CACHE_CAP: usize = 24;

#[derive(Clone, Debug)]
struct FileEntry {
    path: PathBuf,
    /// 文件修改时间（UNIX 秒）。只精确到秒：图标缓存目录的文件不会被同秒反复替换，
    /// 真要同秒内换图，最多晚一秒生效，比每帧 stat + 解码划算。
    mtime: u64,
    img: Image,
}

#[derive(Clone, Debug)]
struct DataUrlEntry {
    /// URL 的 64 位 hash（`DefaultHasher`，同一进程内稳定）。
    key: u64,
    /// URL 字节长度，和 hash 一起当 key，避免不同 URL 撞 hash 时画错图。
    len: usize,
    img: Image,
}

thread_local! {
    static FILE_CACHE: RefCell<Vec<FileEntry>> = const { RefCell::new(Vec::new()) };
    static DATA_URL_CACHE: RefCell<Vec<DataUrlEntry>> = const { RefCell::new(Vec::new()) };
}

/// 通用的「往 LRU 尾部放一条，超上限就从头部淘汰最早」。
///
/// 缓存都很小（≤32），`drain(0..extra)` 的 O(n) 拷贝完全无所谓，换来实现简单、无额外依赖。
fn lru_put<T>(cache: &mut Vec<T>, entry: T, cap: usize) {
    debug_assert!(cap > 0);
    if cache.len() >= cap {
        let extra = cache.len() + 1 - cap;
        cache.drain(0..extra);
    }
    cache.push(entry);
}

/// 取文件的修改时间（UNIX 秒）。
///
/// - 文件不存在 / 读不到 metadata → `None`（调用方据此返回 `None`，不画）；
/// - 系统拿不到 mtime（极少数文件系统）→ 退化成 `0`：仍允许解码，只是失去「文件变了」的
///   检测能力，好过整张图都不显示。
fn file_mtime_secs(path: &Path) -> Option<u64> {
    let meta = std::fs::metadata(path).ok()?;
    Some(
        meta.modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0),
    )
}

/// data URL 的缓存 key：`(hash, 长度)`。只用来做相等比较，不参与 D2D 绘制。
fn url_fingerprint(url: &str) -> (u64, usize) {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    url.hash(&mut h);
    (h.finish(), url.len())
}

/// 按文件路径 + mtime 缓存解码结果（线程局部；主界面只在一个 UI 线程画）。
///
/// 只有「第一次见这个路径」或「文件 mtime 变了」才会真正 `decode_file`，其余命中缓存。
/// 文件不存在 / 读不了 / 解码失败返回 `None`；文件变了但新图坏了时，旧的缓存条目会被丢掉，
/// 不会把上次的旧图当新图返回。
pub fn load_file(path: &Path) -> Option<Image> {
    let mtime = file_mtime_secs(path)?;

    let cached = FILE_CACHE.with(|cell| -> Option<Image> {
        let mut cache = cell.borrow_mut();
        let idx = cache.iter().position(|e| e.path == path)?;
        if cache[idx].mtime != mtime {
            // 文件在这之后被改过：旧图作废，走下面的重新解码。
            cache.remove(idx);
            return None;
        }
        // 命中：挪到尾部（最近使用），再返回一份克隆。
        let e = cache.remove(idx);
        let img = e.img.clone();
        cache.push(e);
        Some(img)
    });
    if cached.is_some() {
        return cached;
    }

    // 解码期间不持有 RefCell 借用：WIC 解码可能比较慢，且失败路径也要干净。
    let img = image::decode_file(path).ok()?;
    FILE_CACHE.with(|cell| {
        lru_put(
            &mut cell.borrow_mut(),
            FileEntry { path: path.to_path_buf(), mtime, img: img.clone() },
            FILE_CACHE_CAP,
        );
    });
    Some(img)
}

/// 按 data URL 字符串缓存解码（音乐封面 / 壁纸）。同一 URL 不重复 decode。
///
/// 非 data URL（比如 `https://…`）、非 base64 载荷、base64 坏数据、WIC 解不出来都返回 `None`。
/// 只缓存成功的解码结果：坏 URL 每帧最多白试一次，但不会把「之后的成功」堵死（换歌换 URL）。
pub fn load_data_url(url: &str) -> Option<Image> {
    let (key, len) = url_fingerprint(url);

    let cached = DATA_URL_CACHE.with(|cell| -> Option<Image> {
        let mut cache = cell.borrow_mut();
        let idx = cache.iter().position(|e| e.key == key && e.len == len)?;
        let e = cache.remove(idx);
        let img = e.img.clone();
        cache.push(e);
        Some(img)
    });
    if cached.is_some() {
        return cached;
    }

    let img = image::decode_data_url(url).ok()?;
    DATA_URL_CACHE.with(|cell| {
        lru_put(
            &mut cell.borrow_mut(),
            DataUrlEntry { key, len, img: img.clone() },
            DATA_URL_CACHE_CAP,
        );
    });
    Some(img)
}

/// 把图片按 `object-fit: cover` 裁切、画进 dst 矩形；圆角裁剪；返回是否成功。
///
/// 圆角用 `Gfx::push_clip_round` 的几何遮罩（D2D 抗锯齿），不是盖四个角。
/// `radius <= 0` / 非有限值时不做圆角层，少一次 PushLayer。
/// dst 宽高非正（还没布局、被折叠）时直接成功返回、什么都不画。
pub fn draw_cover(g: &Gfx, img: &Image, dst: D2D_RECT_F, radius: f32) -> Result<()> {
    let w = dst.right - dst.left;
    let h = dst.bottom - dst.top;
    if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) || img.w == 0 || img.h == 0 {
        return Ok(());
    }

    let bmp = image::bitmap(g, img)?;
    let src = image::cover_src(img, w, h);

    if radius.is_finite() && radius > 0.0 {
        // 半径不能超过短边一半，否则 D2D 的圆角几何会退化/夹取，先自己夹好，口径稳定。
        let r = radius.min(w.min(h) * 0.5);
        g.push_clip_round(dst, r)?;
        let drawn = image::draw(g, &bmp, src, dst);
        g.pop_clip_round();
        drawn
    } else {
        image::draw(g, &bmp, src, dst)
    }
}

/// 文件版：`load_file` + `draw_cover`；文件不存在 / 解码失败 / 绘制失败返回 `false`（不画）。
pub fn draw_file_cover(g: &Gfx, path: &Path, dst: D2D_RECT_F, radius: f32) -> bool {
    let Some(img) = load_file(path) else {
        return false;
    };
    draw_cover(g, &img, dst, radius).is_ok()
}

// 说明：可选的 `bitmap()` 直通没有实现。调用方真要「一张图只建一次位图」时，
// 直接调 `minicard_draw::image::bitmap` 即可（签名完全一样），这里不再多包一层没有语义的函数。

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    /// 2×2 四色 PNG（和 `minicard_draw::image` 测试里同一份：红/绿/蓝/黄）。
    const PNG_2X2: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
        0x44, 0x52, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x08, 0x02, 0x00, 0x00,
        0x00, 0xfd, 0xd4, 0x9a, 0x73, 0x00, 0x00, 0x00, 0x15, 0x49, 0x44, 0x41, 0x54, 0x78,
        0xda, 0x05, 0xc1, 0x01, 0x01, 0x00, 0x00, 0x00, 0x80, 0x10, 0xff, 0x4f, 0x17, 0x42,
        0x50, 0x19, 0x1e, 0xef, 0x04, 0xfc, 0x15, 0xda, 0x49, 0x30, 0x00, 0x00, 0x00, 0x00,
        0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    /// WIC 走 CoCreateInstance，当前测试线程得先起 COM（已初始化会返回 S_FALSE，忽略）。
    /// 参考 `minicard_draw::image` 里的测试写法。
    fn ensure_com() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            );
        }
    }

    /// 临时 PNG，Drop 时删文件。文件名带进程号 + 纳秒，测试并行也不会互踩。
    struct TempPng {
        path: PathBuf,
    }

    impl TempPng {
        fn new() -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "minicard-imgcache-test-{}-{nanos}.png",
                std::process::id()
            ));
            std::fs::write(&path, PNG_2X2).expect("写临时 PNG 失败");
            Self { path }
        }
    }

    impl Drop for TempPng {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    fn fake_img(w: u32, h: u32) -> Image {
        Image { w, h, bgra: vec![0; (w * h * 4) as usize] }
    }

    #[test]
    fn 不存在的路径直接返回_none_不依赖_com() {
        // 连 metadata 都拿不到，应该在任何 WIC 调用之前就短路。
        let missing = std::env::temp_dir()
            .join("minicard-imgcache-绝不存在")
            .join("nope.png");
        assert!(load_file(&missing).is_none(), "不存在的文件必须返回 None");
        // 目录能 stat 到，但 fs::read 会失败 → 解码失败 → None（不能 panic）
        assert!(load_file(&std::env::temp_dir()).is_none(), "目录不能当图片解码");
    }

    #[test]
    fn load_file_两次都成功且尺寸正确() {
        ensure_com();
        let png = TempPng::new();
        let a = load_file(&png.path).expect("第一次应解码成功");
        assert_eq!((a.w, a.h), (2, 2), "PNG 尺寸不对");
        // 第二次应该走缓存；至少结果必须一致、不能 panic。
        let b = load_file(&png.path).expect("第二次应命中缓存成功");
        assert_eq!((b.w, b.h), (2, 2));
        assert_eq!(a.bgra, b.bgra, "两次返回的内容应一致");
    }

    #[test]
    fn 同路径同_mtime_命中缓存_不同_mtime_重新解码() {
        ensure_com();
        let png = TempPng::new();
        let mtime = file_mtime_secs(&png.path).expect("临时文件应有 mtime");

        // 先塞一条「假的 1×1」缓存，mtime 对齐 → load_file 必须直接返回它（证明 key 命中，
        // 没有去解码磁盘上那张 2×2 的图）。
        FILE_CACHE.with(|cell| {
            let mut cache = cell.borrow_mut();
            cache.clear();
            cache.push(FileEntry {
                path: png.path.clone(),
                mtime,
                img: fake_img(1, 1),
            });
        });
        let hit = load_file(&png.path).expect("命中缓存应返回 Some");
        assert_eq!((hit.w, hit.h), (1, 1), "mtime 相同应命中缓存，而不是重新解码");

        // mtime 改成「另一秒」→ 缓存失效，必须重新解码出真实的 2×2。
        FILE_CACHE.with(|cell| {
            let mut cache = cell.borrow_mut();
            cache.clear();
            cache.push(FileEntry {
                path: png.path.clone(),
                mtime: mtime.wrapping_add(1),
                img: fake_img(1, 1),
            });
        });
        let fresh = load_file(&png.path).expect("mtime 变了应重新解码");
        assert_eq!((fresh.w, fresh.h), (2, 2), "mtime 变了必须重新解码，不能返回旧图");
    }

    #[test]
    fn load_data_url_命中缓存且坏输入返回_none() {
        ensure_com();
        let url = format!("data:image/png;base64,{}", minicard_core::base64_encode(PNG_2X2));
        let a = load_data_url(&url).expect("合法 data URL 应解码成功");
        assert_eq!((a.w, a.h), (2, 2));
        let b = load_data_url(&url).expect("同一 URL 应命中缓存成功");
        assert_eq!(a.bgra, b.bgra, "同一 URL 两次结果应一致");

        // 非 data URL / 空串：在 WIC 之前就应 None。
        assert!(load_data_url("https://example.com/cover.png").is_none());
        assert!(load_data_url("").is_none());
        // data URL 但 base64 坏数据：解码失败也应 None，不能 panic。
        assert!(load_data_url("data:image/png;base64,!!!!").is_none());
    }

    #[test]
    fn 文件缓存超过上限淘汰最早() {
        FILE_CACHE.with(|cell| {
            let mut cache = cell.borrow_mut();
            cache.clear();
            for i in 0..(FILE_CACHE_CAP + 5) as u64 {
                lru_put(
                    &mut cache,
                    FileEntry {
                        path: PathBuf::from(format!("C:/fake/icon-{i}.png")),
                        mtime: i,
                        img: fake_img(1, 1),
                    },
                    FILE_CACHE_CAP,
                );
            }
            assert_eq!(cache.len(), FILE_CACHE_CAP, "文件缓存必须封顶");
            assert_eq!(cache.first().unwrap().mtime, 5, "应淘汰最早的 5 条");
            assert_eq!(
                cache.last().unwrap().mtime,
                (FILE_CACHE_CAP + 4) as u64,
                "最新一条应在 LRU 尾部"
            );
        });
    }

    #[test]
    fn data_url_缓存超过上限淘汰最早() {
        DATA_URL_CACHE.with(|cell| {
            let mut cache = cell.borrow_mut();
            cache.clear();
            for i in 0..(DATA_URL_CACHE_CAP + 6) as u64 {
                lru_put(
                    &mut cache,
                    DataUrlEntry { key: i, len: i as usize, img: fake_img(1, 1) },
                    DATA_URL_CACHE_CAP,
                );
            }
            assert_eq!(cache.len(), DATA_URL_CACHE_CAP, "data URL 缓存必须封顶");
            assert_eq!(cache.first().unwrap().key, 6, "应淘汰最早的 6 条");
            assert_eq!(
                cache.last().unwrap().key,
                (DATA_URL_CACHE_CAP + 5) as u64,
                "最新一条应在 LRU 尾部"
            );
        });
    }

    #[test]
    fn url_指纹区分不同_url() {
        let a = url_fingerprint("data:image/png;base64,AAAA");
        let b = url_fingerprint("data:image/png;base64,BBBB");
        assert_ne!(a, b, "不同 URL 的指纹不应相同");
        assert_eq!(url_fingerprint("same"), url_fingerprint("same"));
    }
}
