//! Reading YAML profiles chosen through the native file picker.

use std::path::Path;

pub fn read_yaml_file(path: &Path) -> Result<(String, String), String> {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !matches!(extension.as_str(), "yml" | "yaml") {
        return Err("请选择扩展名为 .yml 或 .yaml 的配置文件".to_string());
    }
    let metadata = std::fs::metadata(path)
        .map_err(|error| format!("无法读取文件信息 {}：{error}", path.display()))?;
    if metadata.len() > 5 * 1024 * 1024 {
        return Err("配置文件超过 5 MB，请拆分或精简后再导入".to_string());
    }
    let content = std::fs::read_to_string(path)
        .map_err(|error| format!("无法读取 {}（需要 UTF-8 文本）：{error}", path.display()))?;
    let content = content.trim_start_matches('\u{feff}').to_string();
    if content.trim().is_empty() {
        return Err("所选配置文件内容为空".to_string());
    }
    let name: String = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty())
        .unwrap_or("导入的配置")
        .chars()
        .take(60)
        .collect();
    Ok((name, content))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_clash_yaml_file_and_strips_bom() {
        let path = std::env::temp_dir().join(format!(
            "meow-desktop-import-test-{}-{}.yml",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::write(
            &path,
            "\u{feff}port: 7890\nsocks-port: 7891\nmode: Rule\nrules:\n  - MATCH,DIRECT\n",
        )
        .unwrap();
        let (name, yaml) = read_yaml_file(&path).unwrap();
        assert!(name.starts_with("meow-desktop-import-test-"));
        assert!(yaml.starts_with("port: 7890"));
        assert!(!yaml.starts_with('\u{feff}'));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn rejects_non_yaml_file() {
        let path = std::env::temp_dir().join("meow-desktop-not-yaml.txt");
        assert!(read_yaml_file(&path).is_err());
    }
}
