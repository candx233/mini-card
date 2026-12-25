//! 进程级回归（P0）：两个**真实进程**同时对同一份 config 做「load → 改 → save」，
//! 各自只改自己那个字段。旧实现下后写者会把先写者的字段整份覆盖；现在必须两边都留住。
//!
//! 做法：测试二进制自己 spawn 自己（带 MC_CFG_CHILD 环境变量走 worker 分支），
//! 两个子进程指向同一个临时 MC_CONFIG_DIR 并发跑 60 轮。

use minicard_core::config::Config;

const ITERS: u32 = 60;
const TEST_NAME: &str = "cross_process_writers_do_not_lose_updates";

fn worker(field: &str) {
    for _ in 0..ITERS {
        let mut c = Config::load();
        if field == "glass" {
            let mut profile = c.settings.effective_glass_profile();
            profile.blur = profile.blur.saturating_add(1);
            c.settings.glass_profile = Some(profile);
        } else {
            c.settings.accent[0] = c.settings.accent[0].saturating_add(1);
        }
        c.save().expect("子进程落盘失败");
    }
}

#[test]
fn cross_process_writers_do_not_lose_updates() {
    if let Ok(field) = std::env::var("MC_CFG_CHILD") {
        worker(&field);
        return;
    }

    let dir = std::env::temp_dir().join(format!("minicard-xproc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("MC_CONFIG_DIR", &dir);

    let mut seed = Config::default();
    // 旧版兼容字段设为非默认可辨识值：新 profile 的保存绝不能顺手改写它们。
    seed.settings.glass_alpha = 44;
    seed.settings.glass_blur = 77;
    seed.settings.accent = [1, 2, 3];
    seed.save().unwrap();

    let exe = std::env::current_exe().unwrap();
    let spawn = |field: &str| {
        std::process::Command::new(&exe)
            .args(["--exact", TEST_NAME, "--nocapture"])
            .env("MC_CFG_CHILD", field)
            .env("MC_CONFIG_DIR", &dir)
            .spawn()
            .expect("spawn 子进程失败")
    };
    let mut a = spawn("glass");
    let mut b = spawn("accent");
    assert!(a.wait().unwrap().success(), "子进程 A（glass_profile）失败");
    assert!(b.wait().unwrap().success(), "子进程 B（accent）失败");

    let fin = Config::load();
    assert_eq!(
        fin.settings.effective_glass_profile(),
        minicard_core::glass::GlassProfile {
            thickness: 30,
            blur: 30 + ITERS as u8,
        },
        "glass_profile 的子进程更新有丢失（期望 thickness=30, blur=30+{ITERS}）"
    );
    assert_eq!(fin.settings.accent, [1 + ITERS as u8, 2, 3], "另一进程的其它设置被覆盖");
    assert_eq!(fin.settings.glass_alpha, 44, "写新 profile 不得覆盖旧兼容字段 glass_alpha");
    assert_eq!(fin.settings.glass_blur, 77, "写新 profile 不得覆盖旧兼容字段 glass_blur");
    assert!(!fin.settings.autostart, "未参与写入的其它设置必须原样保留");
    // 0.1.7 起配置拆成 5 个段文件，坏文件取证副本是 `<段>.toml.bad`
    let bad: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.ends_with(".bad"))
        .collect();
    assert!(bad.is_empty(), "子进程读到过写了一半的配置：{bad:?}");

    let _ = std::fs::remove_dir_all(&dir);
}
