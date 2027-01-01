/// 与 C# 版 KeywordMatch 等价：只保留字母/数字/汉字，英文转小写。
pub fn normalize(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// 归一化后的子串包含（唯一的命中判定规则，不做模糊匹配）。
pub fn contains_normalized(ocr_text: &str, normalized_keyword: &str) -> bool {
    !normalized_keyword.is_empty()
        && normalize(ocr_text).contains(normalized_keyword)
}

pub fn contains(ocr_text: &str, keyword: &str) -> bool {
    contains_normalized(ocr_text, &normalize(keyword))
}

fn levenshtein_chars(a: &[char], b: &[char]) -> usize {
    let (m, n) = (a.len(), b.len());
    let mut prev: Vec<usize> = (0..=n).collect();
    let mut cur = vec![0usize; n + 1];
    for i in 1..=m {
        cur[0] = i;
        for j in 1..=n {
            let sub = prev[j - 1] + usize::from(a[i - 1] != b[j - 1]);
            cur[j] = sub.min(prev[j] + 1).min(cur[j - 1] + 1);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[n]
}

/// 归一化文本与关键字的最小滑窗编辑距离（窗口长度 len-2..=len+2）。
/// 仅用于判断「疑似命中 → 是否值得/复核引擎再识别一次」，不参与点击判定。
pub fn min_window_distance(ocr_text: &str, normalized_keyword: &str) -> usize {
    let n: Vec<char> = normalize(ocr_text).chars().collect();
    let k: Vec<char> = normalized_keyword.chars().collect();
    let l = k.len();
    if l == 0 || n.is_empty() {
        return l;
    }
    let lo = l.saturating_sub(2).max(1);
    let mut best = usize::MAX;
    for wl in lo..=l + 2 {
        if wl > n.len() {
            continue;
        }
        for i in 0..=n.len() - wl {
            let d = levenshtein_chars(&n[i..i + wl], &k);
            if d < best {
                best = d;
                if best == 0 {
                    return 0;
                }
            }
        }
    }
    if best == usize::MAX {
        best = levenshtein_chars(&n, &k);
    }
    best
}

/// 近形复核阈值：关键字越长可容忍的差异越多（len/5，至少 1 字）。
pub fn near_miss_threshold(normalized_keyword_len: usize) -> usize {
    (normalized_keyword_len / 5).max(1)
}

/// 「疑似命中」：文本与关键字高度形近但未精确包含（例如 OCR 把「排队」误识成「排邦队」）。
pub fn is_near_miss(ocr_text: &str, normalized_keyword: &str) -> bool {
    let l = normalized_keyword.chars().count();
    if l < 2 {
        return false;
    }
    min_window_distance(ocr_text, normalized_keyword) <= near_miss_threshold(l)
}
