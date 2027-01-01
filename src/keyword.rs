/// 与 C# 版 KeywordMatch 等价：只保留字母/数字/汉字，英文转小写。
pub fn normalize(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

pub fn contains_normalized(ocr_text: &str, normalized_keyword: &str) -> bool {
    !normalized_keyword.is_empty()
        && normalize(ocr_text).contains(normalized_keyword)
}

pub fn contains(ocr_text: &str, keyword: &str) -> bool {
    contains_normalized(ocr_text, &normalize(keyword))
}
