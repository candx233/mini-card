//! 主界面 UI 原语（P1 起步）。
//!
//! 只做「与绘制无关」的部分：矩形、命中表、滚动、焦点。
//! 不依赖 `minicard-shell` / `tauri`，所以单测极快，也能给以后的页面复用。
//!
//! 命中的口径：同一坐标可能命中多层（卡片行 + 行内按钮 + 滚动条），
//! 取 `z` 最大者；`clip` 先判，保证滚出视口的行不误命中。

pub type Id = u32;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    pub fn right(self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(self) -> f32 {
        self.y + self.h
    }
    pub fn contains(self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
    pub fn is_empty(self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }
    pub fn inset(self, d: f32) -> Self {
        Self::new(
            self.x + d,
            self.y + d,
            (self.w - 2.0 * d).max(0.0),
            (self.h - 2.0 * d).max(0.0),
        )
    }
    /// 交集；无交集返回空矩形。
    pub fn intersect(self, o: Rect) -> Self {
        let x0 = self.x.max(o.x);
        let y0 = self.y.max(o.y);
        let x1 = self.right().min(o.right());
        let y1 = self.bottom().min(o.bottom());
        Self::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub id: Id,
    pub rect: Rect,
    pub clip: Option<Rect>,
    pub z: u32,
}

/// 绘制时顺手 push 的命中表；事件时 `hit_at` 取最上层。
///
/// `offset` / `clip` 是「当前绘制作用域」的偏移与裁剪：页面内容被整体平移或
/// 裁剪时（例如设置页滚动），在这个作用域里 push 的命中会一并换算到窗口坐标，
/// 这样 rail / 标题栏这种不参与滚动的命中不会被误平移。
#[derive(Default, Debug)]
pub struct HitTable {
    hits: Vec<Hit>,
    offset: (f32, f32),
    clip: Option<Rect>,
}

impl HitTable {
    pub fn clear(&mut self) {
        self.hits.clear();
        self.offset = (0.0, 0.0);
        self.clip = None;
    }
    /// 当前作用域的绘制偏移（内容坐标 → 窗口坐标）。
    pub fn set_offset(&mut self, dx: f32, dy: f32) {
        self.offset = (dx, dy);
    }
    pub fn clear_offset(&mut self) {
        self.offset = (0.0, 0.0);
    }
    /// 当前作用域的可见裁剪；push 的 hit 会和它求交。
    pub fn set_clip(&mut self, clip: Option<Rect>) {
        self.clip = clip;
    }
    pub fn push(&mut self, mut hit: Hit) {
        let (dx, dy) = self.offset;
        if dx != 0.0 || dy != 0.0 {
            hit.rect.x += dx;
            hit.rect.y += dy;
            if let Some(c) = hit.clip.as_mut() {
                c.x += dx;
                c.y += dy;
            }
        }
        if let Some(scope) = self.clip {
            hit.clip = Some(hit.clip.map_or(scope, |c| c.intersect(scope)));
        }
        self.hits.push(hit);
    }
    pub fn len(&self) -> usize {
        self.hits.len()
    }
    pub fn is_empty(&self) -> bool {
        self.hits.is_empty()
    }
    pub fn hit_at(&self, x: f32, y: f32) -> Option<Id> {
        self.hits
            .iter()
            .filter(|h| h.clip.map_or(true, |c| c.contains(x, y)) && h.rect.contains(x, y))
            .max_by_key(|h| h.z)
            .map(|h| h.id)
    }
    pub fn hits(&self) -> &[Hit] {
        &self.hits
    }
}

/// 单轴滚动。`offset` 是内容已滚过的距离（0..=max）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Scroll {
    pub offset: f32,
    pub viewport: f32,
    pub content: f32,
}

impl Scroll {
    pub fn new(viewport: f32, content: f32) -> Self {
        Self {
            offset: 0.0,
            viewport,
            content,
        }
    }
    pub fn max(&self) -> f32 {
        (self.content - self.viewport).max(0.0)
    }
    pub fn clamp(&mut self) {
        self.offset = self.offset.clamp(0.0, self.max());
    }
    pub fn scroll_by(&mut self, dy: f32) {
        self.offset += dy;
        self.clamp();
    }
    /// 让第 `i` 行完整露出；返回是否本来就在视口内。
    pub fn reveal(&mut self, i: usize, row_h: f32) -> bool {
        let top = i as f32 * row_h;
        let bot = top + row_h;
        let was = top >= self.offset && bot <= self.offset + self.viewport;
        if top < self.offset {
            self.offset = top;
        } else if bot > self.offset + self.viewport {
            self.offset = bot - self.viewport;
        }
        self.clamp();
        was
    }
    /// thumb 的 (y, h)，用于画滚动条。
    pub fn thumb(&self, track_h: f32, min_h: f32) -> (f32, f32) {
        if self.content <= 0.0 {
            return (0.0, track_h);
        }
        let h = (track_h * self.viewport / self.content)
            .max(min_h)
            .min(track_h);
        let max = self.max();
        let y = if max <= 0.0 {
            0.0
        } else {
            (track_h - h) * (self.offset / max)
        };
        (y, h)
    }
}

/// Tab 焦点顺序：顺序由调用方给，循环前后移动。
#[derive(Default, Debug)]
pub struct Focus {
    order: Vec<Id>,
    current: Option<Id>,
}

impl Focus {
    pub fn set_order(&mut self, order: Vec<Id>) {
        self.order = order;
        if self.current.map_or(true, |c| !self.order.contains(&c)) {
            self.current = self.order.first().copied();
        }
    }
    pub fn current(&self) -> Option<Id> {
        self.current
    }
    pub fn focus(&mut self, id: Id) -> bool {
        if self.order.contains(&id) {
            self.current = Some(id);
            true
        } else {
            false
        }
    }
    pub fn next(&mut self) -> Option<Id> {
        self.step(1)
    }
    pub fn prev(&mut self) -> Option<Id> {
        self.step(-1)
    }
    fn step(&mut self, d: isize) -> Option<Id> {
        if self.order.is_empty() {
            return None;
        }
        let i = self
            .current
            .and_then(|c| self.order.iter().position(|&x| x == c))
            .unwrap_or(0) as isize;
        let n = self.order.len() as isize;
        let j = (i + d).rem_euclid(n) as usize;
        self.current = Some(self.order[j]);
        self.current
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_respects_clip_and_z() {
        let mut t = HitTable::default();
        t.push(Hit {
            id: 1,
            rect: Rect::new(0.0, 0.0, 100.0, 20.0),
            clip: Some(Rect::new(0.0, 0.0, 100.0, 15.0)),
            z: 1,
        });
        t.push(Hit {
            id: 2,
            rect: Rect::new(80.0, 0.0, 20.0, 20.0),
            clip: None,
            z: 2,
        });
        assert_eq!(t.hit_at(10.0, 10.0), Some(1));
        // 行被裁掉的下半截不命中
        assert_eq!(t.hit_at(10.0, 18.0), None);
        // 更高的 z 赢
        assert_eq!(t.hit_at(85.0, 10.0), Some(2));
        // 滚出视口（clip 外）也不命中
        t.push(Hit {
            id: 3,
            rect: Rect::new(0.0, 0.0, 100.0, 20.0),
            clip: Some(Rect::new(0.0, 100.0, 100.0, 20.0)),
            z: 9,
        });
        assert_eq!(t.hit_at(10.0, 10.0), Some(1));
    }

    #[test]
    fn hit_scope_offset_and_clip() {
        let mut t = HitTable::default();
        // rail：作用域外，窗口坐标
        t.push(Hit {
            id: 1,
            rect: Rect::new(10.0, 0.0, 40.0, 30.0),
            clip: None,
            z: 10,
        });
        // 设置页内容：内容坐标 (100,100)，整体上移 60 → 窗口 y=40
        t.set_offset(0.0, -60.0);
        t.set_clip(Some(Rect::new(64.0, 30.0, 900.0, 600.0)));
        t.push(Hit {
            id: 2,
            rect: Rect::new(100.0, 100.0, 40.0, 40.0),
            clip: None,
            z: 10,
        });
        // 滚出裁剪区的行：内容 y=10 → 窗口 y=-50，不应命中
        t.push(Hit {
            id: 3,
            rect: Rect::new(100.0, 10.0, 40.0, 40.0),
            clip: None,
            z: 10,
        });
        t.clear_offset();
        t.set_clip(None);

        assert_eq!(t.hit_at(20.0, 20.0), Some(1));
        assert_eq!(t.hit_at(120.0, 45.0), Some(2));
        assert_eq!(t.hit_at(120.0, 80.0), None);
        assert_eq!(t.hit_at(120.0, -10.0), None);
    }

    #[test]
    fn scroll_clamps_and_reveals() {
        let mut s = Scroll::new(200.0, 500.0);
        assert_eq!(s.max(), 300.0);
        s.scroll_by(400.0);
        assert_eq!(s.offset, 300.0);
        s.scroll_by(-1000.0);
        assert_eq!(s.offset, 0.0);
        assert!(s.reveal(2, 34.0)); // 68..102 已在 0..200
        assert!(!s.reveal(10, 34.0)); // 340..374 需要滚
        assert!((s.offset - 174.0).abs() < 1e-4);
    }

    #[test]
    fn thumb_stays_in_track() {
        let s = Scroll {
            offset: 150.0,
            viewport: 200.0,
            content: 500.0,
        };
        let (y, h) = s.thumb(200.0, 18.0);
        assert!(h >= 18.0 && y >= 0.0 && y + h <= 200.0 + 1e-4);
        assert!((y - 60.0).abs() < 1e-4); // (200-80)*150/300
    }

    #[test]
    fn focus_wraps() {
        let mut f = Focus::default();
        f.set_order(vec![10, 20, 30]);
        assert_eq!(f.current(), Some(10));
        assert_eq!(f.next(), Some(20));
        assert_eq!(f.next(), Some(30));
        assert_eq!(f.next(), Some(10));
        assert_eq!(f.prev(), Some(30));
        assert!(!f.focus(99));
        assert_eq!(f.current(), Some(30));
    }
}
