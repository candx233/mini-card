//! 主界面四页枚举与 rail 单一页序表。
//!
//! `NAV_ITEMS` 是页序的唯一来源：`desk` 画 rail、`native_main` 路由点击/托盘切页
//! 都只认这一张表，不再各写一份页序数组（删中间页时禁止 `page as usize` 残留错位）。

use crate::icons::Icon;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Desk,
    Dock,
    Appearance,
    Settings,
}

/// rail 的单一四页表（0.1.7 B1）：枚举顺序 = rail 自上而下的图标顺序。
/// `desk` 画 rail、`native_main` 路由点击/托盘切页都只认这一张表，
/// 不再各写一份页序数组（删中间页时禁止 `page as usize` 残留错位）。
#[derive(Clone, Copy, Debug)]
pub struct NavItem {
    pub page: Page,
    pub icon: Icon,
    pub title: &'static str,
}

pub const NAV_ITEMS: [NavItem; 4] = [
    NavItem {
        page: Page::Desk,
        icon: Icon::Desk,
        title: "桌面卡片",
    },
    NavItem {
        page: Page::Dock,
        icon: Icon::Dock,
        title: "Dock",
    },
    NavItem {
        page: Page::Appearance,
        icon: Icon::Appearance,
        title: "外观",
    },
    NavItem {
        page: Page::Settings,
        icon: Icon::Settings,
        title: "设置",
    },
];

impl Page {
    pub fn nav_index(self) -> usize {
        NAV_ITEMS.iter().position(|n| n.page == self).unwrap_or(0)
    }

    pub fn from_nav_index(idx: usize) -> Option<Page> {
        NAV_ITEMS.get(idx).map(|n| n.page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 四页表是唯一页序来源：每个 Page 恰好出现一次，`nav_index`/`from_nav_index`
    /// 与表位置互逆，图标互不重复（rail 删页后不许再靠 `page as usize` 猜序号）。
    #[test]
    fn nav_table_is_the_single_four_page_source() {
        assert_eq!(NAV_ITEMS.len(), 4);
        for (i, item) in NAV_ITEMS.iter().enumerate() {
            assert_eq!(
                item.page.nav_index(),
                i,
                "{:?} 的 nav_index 应等于表位置",
                item.page
            );
            assert_eq!(Page::from_nav_index(i), Some(item.page));
            assert!(!item.title.is_empty());
            for other in NAV_ITEMS.iter().skip(i + 1) {
                assert_ne!(item.page, other.page, "页不能在表里重复");
                assert_ne!(item.icon, other.icon, "rail 图标不能重复");
            }
        }
        assert_eq!(Page::from_nav_index(4), None, "四页表外没有第五页");
    }
}
