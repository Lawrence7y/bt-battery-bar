//! 调色板：条的配色由**任务栏底色**推导，而不是写死一套高对比色。
//!
//! 关键约束（也是旧版"字糊"的根因）：条是 `WS_EX_LAYERED + LWA_COLORKEY`
//! 的抠色窗口，文字/图形的抗锯齿边缘会和**背景**混合，而背景就是色键色。
//! 所以色键色必须等于任务栏底色 —— 这样边缘像素恰好等于"文字叠在任务栏上"，
//! 既不会出现品红毛边，也不再需要 8 向黑描边（描边才是把字糊掉的东西）。

/// Windows COLORREF: 0x00BBGGRR
pub type Rgb = u32;

pub const fn rgb(r: u8, g: u8, b: u8) -> Rgb {
    ((b as u32) << 16) | ((g as u32) << 8) | (r as u32)
}

/// 溢出面板 / 悬浮提示的色键：这些窗口的文字坐在**不透明卡片**上，
/// 边缘混合的是卡片色而不是色键色，因此可以继续用品红，与任务栏无关。
pub const CHROMA: Rgb = rgb(0xFF, 0x00, 0xFF);

/// 面板 / 提示框的不透明卡片底色。
pub const CARD: Rgb = rgb(0x20, 0x22, 0x28);

/// 采样不到任务栏底色时的兜底（Win11 深色任务栏的典型值）。
pub const FALLBACK_KEY: Rgb = rgb(0x20, 0x20, 0x20);

/// `GetPixel` 失败时的返回值（CLR_INVALID）。
pub const CLR_INVALID_COLOR: Rgb = 0xFFFF_FFFF;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Theme {
    /// 条的色键色 = 采样到的条背后底色。同时是抗锯齿边缘的混合对象。
    pub key: Rgb,
    /// 底色是浅色 → 用深色文字（反之用浅色文字）。
    pub light: bool,
    /// 主文字（设备名、电量数字）。
    pub fg: Rgb,
    /// 次要文字（离线、`--`、提示）：向底色混合约 55%。
    pub fg_dim: Rgb,
    /// 文字软阴影 —— **已按底色预混成不透明色**。干净任务栏上它与底色几乎相同
    /// （等于隐形），壁纸透出来的花底上则把字托起来，因此不需要旧版那种满强度描边。
    pub shadow: Rgb,
    pub state_ok: Rgb,
    pub state_mid: Rgb,
    pub state_low: Rgb,
    pub state_off: Rgb,
}

impl Theme {
    /// 按"条背后的底色"推导整套配色。深色底 → 浅字，浅色底 → 深字。
    pub fn from_key(key: Rgb) -> Self {
        let light = luminance(key) > 140;
        let fg = if light {
            rgb(0x1B, 0x1B, 0x1F)
        } else {
            rgb(0xE6, 0xE6, 0xE9)
        };
        let (state_ok, state_mid, state_low, state_off) = if light {
            (
                rgb(0x3F, 0x7F, 0x5B),
                rgb(0x96, 0x76, 0x2F),
                rgb(0xA9, 0x4F, 0x4F),
                rgb(0x75, 0x75, 0x7E),
            )
        } else {
            (
                rgb(0x6F, 0xA9, 0x86),
                rgb(0xC9, 0xA1, 0x59),
                rgb(0xC9, 0x70, 0x70),
                rgb(0x8A, 0x8A, 0x92),
            )
        };
        Self {
            key,
            light,
            fg,
            fg_dim: blend(fg, key, 140),
            shadow: if light {
                blend(rgb(0xFF, 0xFF, 0xFF), key, 140)
            } else {
                blend(rgb(0x0A, 0x0A, 0x0C), key, 112)
            },
            state_ok,
            state_mid,
            state_low,
            state_off,
        }
    }

    /// 状态点 / 电量填充色：离线灰、低电红、半电琥珀、其余绿。
    pub fn state(&self, connected: bool, battery: Option<u8>, low_alert: u8) -> Rgb {
        if !connected {
            return self.state_off;
        }
        match battery {
            Some(v) if v <= low_alert => self.state_low,
            Some(v) if v <= 50 => self.state_mid,
            _ => self.state_ok,
        }
    }

    /// 电量数字/字形外壳的颜色：只有**异常**才上色，正常态保持中性主文字色。
    pub fn accent(&self, connected: bool, battery: Option<u8>, low_alert: u8) -> Rgb {
        if !connected {
            return self.fg_dim;
        }
        match battery {
            Some(v) if v <= low_alert => self.state_low,
            _ => self.fg,
        }
    }
}

/// Rec.601 亮度，0..=255。
pub fn luminance(c: Rgb) -> u32 {
    let (r, g, b) = ((c & 0xFF), ((c >> 8) & 0xFF), ((c >> 16) & 0xFF));
    (r * 299 + g * 587 + b * 114) / 1000
}

/// 把 `fg` 按 `a`（0..=255）叠到 `base` 上 —— 用来在**已知底色**上伪造
/// 半透明文字（抠色窗口里没有真正的 alpha 通道可用）。
pub fn blend(fg: Rgb, base: Rgb, a: u32) -> Rgb {
    let a = a.min(255);
    let b = 255 - a;
    let mix = |f: u32, ba: u32| ((f * a + ba * b + 127) / 255) as u8;
    rgb(
        mix(fg & 0xFF, base & 0xFF),
        mix((fg >> 8) & 0xFF, (base >> 8) & 0xFF),
        mix((fg >> 16) & 0xFF, (base >> 16) & 0xFF),
    )
}

/// 两次采样的色键是否"基本相同"。
///
/// 合成器/任务栏给出的像素值会在 ±1 上抖动，直接按位比较会让色键来回跳，
/// 条每隔一秒就重绘一次 —— 悬停提示会被反复打断，轮询也白烧。
pub fn key_stable(a: Rgb, b: Rgb) -> bool {
    let d = |x: Rgb, y: Rgb| (x as i32 - y as i32).abs();
    d(a & 0xFF, b & 0xFF) <= 8
        && d((a >> 8) & 0xFF, (b >> 8) & 0xFF) <= 8
        && d((a >> 16) & 0xFF, (b >> 16) & 0xFF) <= 8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb_packs_colorref_bgr() {
        // COLORREF is 0x00BBGGRR so red stays red in GDI.
        assert_eq!(rgb(0xE8, 0x3A, 0x3A), 0x003A_3AE8);
        assert_eq!(rgb(0x1F, 0xB8, 0x54), 0x0054_B81F);
        assert_eq!(CHROMA, 0x00FF_00FF);
    }

    #[test]
    fn dark_key_gets_light_text_light_key_gets_dark_text() {
        let dark = Theme::from_key(FALLBACK_KEY);
        assert!(!dark.light);
        assert_eq!(dark.fg, rgb(0xE6, 0xE6, 0xE9));
        // 文字必须与底色有足够反差，绝不等于色键色（等于就会被抠掉）
        assert_ne!(dark.fg, dark.key);

        let light = Theme::from_key(rgb(0xF3, 0xF3, 0xF3));
        assert!(light.light);
        assert_eq!(light.fg, rgb(0x1B, 0x1B, 0x1F));
        assert_ne!(light.fg, light.key);
    }

    /// 离线/次要文字是"向底色混合 55%"，深浅两种底色下都必须与主文字不同。
    #[test]
    fn dim_text_blends_toward_the_backdrop() {
        for key in [FALLBACK_KEY, rgb(0xF3, 0xF3, 0xF3)] {
            let t = Theme::from_key(key);
            assert_ne!(t.fg_dim, t.fg);
            assert_ne!(t.fg_dim, t.key);
            assert_eq!(blend(t.fg, key, 140), t.fg_dim);
        }
    }

    /// blend 的端点：a=0 得底色，a=255 得原色。
    #[test]
    fn blend_endpoints() {
        let fg = rgb(0xE6, 0xE6, 0xE9);
        let base = rgb(0x20, 0x20, 0x20);
        assert_eq!(blend(fg, base, 0), base);
        assert_eq!(blend(fg, base, 255), fg);
    }

    #[test]
    fn state_colors_follow_thresholds_and_offline() {
        let t = Theme::from_key(FALLBACK_KEY);
        assert_eq!(t.state(false, Some(90), 20), t.state_off);
        assert_eq!(t.state(true, Some(5), 20), t.state_low);
        assert_eq!(t.state(true, Some(40), 20), t.state_mid);
        assert_eq!(t.state(true, Some(90), 20), t.state_ok);
        // 已连接但设备没开放电池服务：中性绿，不是灰（灰代表离线）
        assert_eq!(t.state(true, None, 20), t.state_ok);
    }

    /// 正常态文字保持中性，只有低电/离线才上色 —— 这是"不要过亮"的落点。
    #[test]
    fn accent_only_paints_anomalies() {
        let t = Theme::from_key(FALLBACK_KEY);
        assert_eq!(t.accent(true, Some(90), 20), t.fg);
        assert_eq!(t.accent(true, Some(40), 20), t.fg);
        assert_eq!(t.accent(true, Some(5), 20), t.state_low);
        assert_eq!(t.accent(false, Some(90), 20), t.fg_dim);
        assert_eq!(t.accent(true, None, 20), t.fg);
    }

    #[test]
    fn luminance_orders_light_and_dark_backdrops() {
        assert!(luminance(rgb(0xF3, 0xF3, 0xF3)) > luminance(FALLBACK_KEY));
    }

    /// ±1 的采样抖动必须被吸收，否则色键每秒一跳 → 条每秒重绘 → 悬停提示被打断。
    #[test]
    fn key_stability_absorbs_single_step_sampling_noise() {
        // 实测遇到过的抖动序列：8F8B62 / 908B62 / 8F8B61
        assert!(key_stable(rgb(0x8F, 0x8B, 0x62), rgb(0x90, 0x8B, 0x62)));
        assert!(key_stable(rgb(0x8F, 0x8B, 0x62), rgb(0x8F, 0x8B, 0x61)));
        assert!(key_stable(rgb(0x8F, 0x8B, 0x62), rgb(0x91, 0x8D, 0x64)));
        // 真正的明暗切换必须被识别出来
        assert!(!key_stable(FALLBACK_KEY, rgb(0xF3, 0xF3, 0xF3)));
        assert!(!key_stable(rgb(0x8F, 0x8B, 0x62), rgb(0x50, 0x7B, 0x86)));
    }

    /// 软阴影必须"预混到不透明"，且不能等于底色（等于就被色键抠掉 = 没有阴影）
    /// 或等于文字色（等于就退回旧版那种满强度描边 = 糊）。
    #[test]
    fn soft_shadow_is_preblended_against_the_backdrop() {
        for key in [FALLBACK_KEY, rgb(0xF3, 0xF3, 0xF3), rgb(0x50, 0x7B, 0x86)] {
            let t = Theme::from_key(key);
            assert_ne!(t.shadow, t.key, "阴影等于底色就会被色键抠掉");
            assert_ne!(t.shadow, t.fg, "阴影等于文字色 = 满强度描边");
            assert_ne!(t.shadow, t.fg_dim);
            if t.light {
                assert!(
                    luminance(t.shadow) > luminance(t.key),
                    "浅色底上阴影要朝更亮的方向"
                );
            } else {
                assert!(
                    luminance(t.shadow) < luminance(t.key),
                    "深色底上阴影要朝更暗的方向"
                );
            }
        }
    }
}
