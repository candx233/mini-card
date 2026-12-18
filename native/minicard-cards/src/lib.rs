//! 卡片视图：一张卡一个模块，输入快照、输出绘制。

pub mod audiopanel;
pub mod calendar;
pub mod clock;
pub mod disks;
pub mod dock;
pub mod glyphs;
pub mod lunar;
pub mod music;
pub mod net;
pub mod netpanel;
pub mod notify;
pub mod perf;
pub mod pomo;
pub mod powerpanel;
pub mod roll;
pub mod todo;
pub mod weather;

#[cfg(test)]
mod tests {
    /// 卡内文字必须走**统一入口** `minicard_draw::text::draw_text`（v4 五段式栅格）。
    ///
    /// 2026-12-11 的字体审计发现：渲染器本身已经是最新的 v4，但十张卡里只有通知/待办两张
    /// 走 `draw_text`，其余八张 + Dock 还直接 `ID2D1DeviceContext::DrawTextLayout`，屏幕上
    /// 实际同时跑着两套文字栅格。那次漏判的根因是「只测了渲染器，没有测接线」。
    ///
    /// 这个测试扫 `src/*.rs` 的**代码部分**（注释不算）：任何直画 D2D 的调用都算违规，
    /// 防止以后再加一张卡时又悄悄退回旧路径。新卡也请用 `draw_text`。
    #[test]
    fn 卡内文字只走统一入口() {
        // 用 concat! 拼出来：不然这个文件自己会被扫到（源码里不能出现连续的模式串）。
        const BANNED: [&str; 4] = [
            concat!("Draw", "TextLayout"),
            concat!("Draw", "Text("),
            concat!("Draw", "GlyphRun"),
            concat!("D2D1_DRAW", "_TEXT_OPTIONS_NONE"),
        ];
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut hits = Vec::new();
        for entry in std::fs::read_dir(&dir).expect("读不到 src 目录") {
            let path = entry.expect("目录项").path();
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let src = std::fs::read_to_string(&path).expect("读源码失败");
            for (i, line) in src.lines().enumerate() {
                // 只查代码：注释里解释「旧 DrawTextLayout」是允许的。
                let code = line.split("//").next().unwrap_or("");
                for pat in BANNED {
                    if code.contains(pat) {
                        hits.push(format!("{name}:{}: {pat}", i + 1));
                    }
                }
            }
        }
        assert!(
            hits.is_empty(),
            "卡片/Dock 的文字必须走 minicard_draw::text::draw_text（v4 五段式栅格），\
             发现直画 D2D 的地方：\n{}",
            hits.join("\n")
        );
    }
}
