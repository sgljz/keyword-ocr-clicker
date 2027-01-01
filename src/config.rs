use std::fs;
use std::path::Path;

#[derive(Clone, Copy, Default)]
pub struct Region {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Region {
    pub fn is_valid(self) -> bool {
        self.w >= 8 && self.h >= 4
    }
}

pub struct AppConfig {
    pub region: Region,
    pub click_x: i32,
    pub click_y: i32,
    pub keyword: String,
    pub count: i32,
    pub interval: i32,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            region: Region::default(),
            click_x: -1,
            click_y: -1,
            keyword: "活动报名即将开始".to_string(),
            count: 3,
            interval: 60,
        }
    }
}

impl AppConfig {
    pub fn has_region(&self) -> bool {
        self.region.is_valid()
    }

    pub fn has_click_point(&self) -> bool {
        self.click_x >= 0 && self.click_y >= 0
    }

    pub fn load(path: &Path) -> Self {
        let mut cfg = Self::default();
        let Ok(text) = fs::read_to_string(path) else { return cfg };
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let k = k.trim();
            let v = v.trim();
            match k {
                "rect" => {
                    let p: Vec<&str> = v.split(',').collect();
                    if p.len() == 4 {
                        if let (Ok(x), Ok(y), Ok(w), Ok(h)) = (
                            p[0].parse::<i32>(), p[1].parse::<i32>(),
                            p[2].parse::<i32>(), p[3].parse::<i32>(),
                        ) {
                            if w > 0 && h > 0 {
                                cfg.region = Region { x, y, w, h };
                            }
                        }
                    }
                }
                "clickx" => { if let Ok(n) = v.parse() { cfg.click_x = n; } }
                "clicky" => { if let Ok(n) = v.parse() { cfg.click_y = n; } }
                "keyword" => { if !v.is_empty() { cfg.keyword = v.to_string(); } }
                "count" => { if let Ok(n) = v.parse::<i32>() { cfg.count = n.clamp(1, 20); } }
                "interval" => { if let Ok(n) = v.parse::<i32>() { cfg.interval = n.clamp(10, 1000); } }
                _ => {}
            }
        }
        cfg
    }

    pub fn save(&self, path: &Path) {
        let text = format!(
            "rect={},{},{},{}\r\nclickx={}\r\nclicky={}\r\nkeyword={}\r\ncount={}\r\ninterval={}\r\n",
            self.region.x, self.region.y, self.region.w, self.region.h,
            self.click_x, self.click_y,
            self.keyword.replace(['\r', '\n'], ""),
            self.count, self.interval,
        );
        let tmp = path.with_extension("ini.tmp");
        if fs::write(&tmp, text).is_ok() {
            let _ = fs::remove_file(path);
            let _ = fs::rename(&tmp, path);
        }
    }
}
