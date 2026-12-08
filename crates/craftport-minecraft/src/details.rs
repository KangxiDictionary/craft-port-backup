// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

//! Project pages ("details") shown before installing a resource.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::{
    cache::{DEFAULT_MANIFEST_TTL, fetch_cached_json},
    curseforge::{self, CURSEFORGE_API_BASE_URL},
    error::Result,
    mirror::DownloadSource,
    modrinth::MODRINTH_API_BASE_URL,
    project::ProjectHost,
};

/// Everything the details page shows about a project.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectDetails {
    pub title: String,
    pub author: String,
    pub summary: String,
    /// Plain text version of the project page body.
    pub description: String,
    pub icon_url: Option<String>,
    /// Screenshot / gallery image URLs, most interesting first.
    pub gallery: Vec<String>,
    pub downloads: Option<u64>,
    pub followers: Option<u64>,
    pub categories: Vec<String>,
    pub license: Option<String>,
    pub website_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ModrinthProject {
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    icon_url: Option<String>,
    #[serde(default)]
    downloads: u64,
    #[serde(default)]
    followers: u64,
    #[serde(default)]
    categories: Vec<String>,
    #[serde(default)]
    license: Option<ModrinthLicense>,
    #[serde(default)]
    source_url: Option<String>,
    #[serde(default)]
    gallery: Vec<ModrinthGalleryItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ModrinthLicense {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ModrinthGalleryItem {
    url: String,
    #[serde(default)]
    featured: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CurseForgeDescription {
    #[serde(default)]
    data: String,
}

/// Fetch the details page of a project.
pub async fn fetch(
    client: &reqwest::Client,
    cache_dir: &Path,
    host: ProjectHost,
    project_id: &str,
    force_refresh: bool,
) -> Result<ProjectDetails> {
    match host {
        ProjectHost::Modrinth => fetch_modrinth(client, cache_dir, project_id, force_refresh).await,
        ProjectHost::CurseForge => {
            fetch_curseforge(client, cache_dir, project_id, force_refresh).await
        }
    }
}

async fn fetch_modrinth(
    client: &reqwest::Client,
    cache_dir: &Path,
    project_id: &str,
    force_refresh: bool,
) -> Result<ProjectDetails> {
    let url = format!("{MODRINTH_API_BASE_URL}/project/{project_id}");
    let project: ModrinthProject = fetch_cached_json(
        client,
        &url,
        cache_dir,
        DEFAULT_MANIFEST_TTL,
        DownloadSource::Official,
        force_refresh,
    )
    .await?;

    let mut gallery: Vec<String> = project
        .gallery
        .iter()
        .filter(|item| !item.url.trim().is_empty())
        .map(|item| (item.featured, item.url.trim().to_string()))
        .collect::<Vec<_>>()
        .into_iter()
        .fold(Vec::new(), |mut acc: Vec<(bool, String)>, entry| {
            if entry.0 {
                acc.insert(0, entry);
            } else {
                acc.push(entry);
            }
            acc
        })
        .into_iter()
        .map(|(_, url)| url)
        .collect();
    gallery.dedup();

    Ok(ProjectDetails {
        title: project.title,
        summary: project.description.clone(),
        description: markdown_to_text(&project.body),
        icon_url: project.icon_url,
        gallery,
        downloads: Some(project.downloads),
        followers: Some(project.followers),
        categories: project.categories,
        license: project.license.and_then(|license| {
            license
                .name
                .filter(|name| !name.trim().is_empty())
                .or(Some(license.id).filter(|id| !id.trim().is_empty()))
        }),
        website_url: project.source_url,
        author: String::new(),
    })
}

async fn fetch_curseforge(
    client: &reqwest::Client,
    cache_dir: &Path,
    project_id: &str,
    force_refresh: bool,
) -> Result<ProjectDetails> {
    let id: u64 = project_id.parse().unwrap_or_default();
    let mut details = ProjectDetails::default();

    if id == 0 {
        return Ok(details);
    }

    if let Ok(mut mods) =
        curseforge::fetch_projects_batch_with_cache(client, &[id], cache_dir, force_refresh).await
        && let Some(info) = mods.pop()
    {
        let author = info
            .authors
            .first()
            .map(|author| author.name.clone())
            .unwrap_or_default();
        let website_url = info.website_url();

        details.title = info.name;
        details.summary = info.summary;
        details.icon_url = info
            .logo
            .and_then(|logo| logo.thumbnail_url.or(logo.url))
            .filter(|url| !url.trim().is_empty());
        details.downloads = Some(info.download_count);
        details.categories = info
            .categories
            .into_iter()
            .map(|category| category.name)
            .filter(|name| !name.trim().is_empty())
            .collect();
        details.author = author;
        details.website_url = website_url;
        details.gallery = info
            .screenshots
            .into_iter()
            .filter_map(|shot| shot.thumbnail_url.or(shot.url))
            .filter(|url| !url.trim().is_empty())
            .collect();
    }

    // The description endpoint is HTML; a missing key or a network error just
    // leaves the summary in place.
    if let Some(description) = fetch_curseforge_description(client, cache_dir, id, force_refresh)
        .await
        .unwrap_or_default()
    {
        details.description = html_to_text(&description);
    }

    Ok(details)
}

async fn fetch_curseforge_description(
    client: &reqwest::Client,
    cache_dir: &Path,
    id: u64,
    force_refresh: bool,
) -> Result<Option<String>> {
    let Some(key) = curseforge::api_key() else {
        return Ok(None);
    };

    let url = format!("{CURSEFORGE_API_BASE_URL}/mods/{id}/description");
    let req = client
        .get(&url)
        .header("x-api-key", key)
        .header(reqwest::header::ACCEPT, "application/json");
    let body: CurseForgeDescription = crate::cache::fetch_cached_request(
        req,
        &url,
        cache_dir,
        DEFAULT_MANIFEST_TTL,
        force_refresh,
    )
    .await?;

    Ok(Some(body.data).filter(|text| !text.trim().is_empty()))
}

/// Convert the markdown body of a Modrinth project page to readable text.
pub fn markdown_to_text(markdown: &str) -> String {
    let mut lines = Vec::new();

    for raw in markdown.lines() {
        let mut line = raw.trim().to_string();

        // Images are shown through the gallery instead; strip them wherever
        // they appear (the body mixes markdown and raw HTML).
        while let Some(start) = line.find("![") {
            let Some(close) = line[start..].find(']') else {
                break;
            };
            let close = start + close;
            let Some(end) = line[close..].find(')') else {
                break;
            };
            let end = close + end;
            line.replace_range(start..=end, "");
        }

        // Horizontal rules carry no information in plain text.
        if line.chars().all(|ch| ch == '-') && line.len() >= 3 {
            continue;
        }

        // Headings, quotes and list markers.
        line = line.trim_start_matches('#').trim_start().to_string();
        line = line.trim_start_matches('>').trim_start().to_string();
        if let Some(rest) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            line = format!("• {}", rest.trim_start());
        }

        // [text](url) -> text (url)
        line = replace_links(&line);
        // Inline code and emphasis.
        line = line.replace('`', "");
        line = line.replace("**", "").replace("__", "");
        line = line.replace("~~", "");

        if line.trim().is_empty() && lines.last().is_some_and(|l: &String| l.is_empty()) {
            continue;
        }

        lines.push(line);
    }

    while lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }

    // Project bodies may embed HTML even though the field is markdown.
    html_to_text(&lines.join("\n"))
}

fn replace_links(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;

    while let Some(start) = rest.find('[') {
        let Some(close) = rest[start..].find("](") else {
            break;
        };
        let close = start + close;
        let Some(end) = rest[close..].find(')') else {
            break;
        };
        let end = close + end;

        out.push_str(&rest[..start]);
        let text = &rest[start + 1..close];
        let url = &rest[close + 2..end];

        if text.trim().is_empty() {
            out.push_str(url);
        } else if url.trim().is_empty() {
            out.push_str(text);
        } else {
            out.push_str(&format!("{text} ({url})"));
        }

        rest = &rest[end + 1..];
    }

    out.push_str(rest);
    out
}

/// Strip HTML tags and decode the few entities that matter for readability.
pub fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;

    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }

    let text = out
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");

    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_markdown_to_text_strips_formatting() {
        let markdown = "# Features\n\n![screenshot](https://example.com/a.png)\n- **Fast** loading\n- See [the wiki](https://example.com)\n\n`code` and *emphasis*";
        let text = markdown_to_text(markdown);

        assert!(!text.contains("!["));
        assert!(!text.contains("**"));
        assert!(!text.contains('`'));
        assert!(text.contains("Features"));
        assert!(text.contains("• Fast loading"));
        assert!(text.contains("the wiki (https://example.com)"));
    }

    #[test]
    fn test_html_to_text_strips_tags_and_entities() {
        let html = "<p>Hello&nbsp;<b>world</b></p><br/><p>Second &amp; last</p>";
        let text = html_to_text(html);

        assert!(!text.contains('<'));
        assert!(text.contains("Hello"));
        assert!(text.contains("world"));
        assert!(text.contains("Second & last"));
    }

    #[test]
    fn test_empty_bodies() {
        assert_eq!(markdown_to_text(""), "");
        assert_eq!(html_to_text(""), "");
    }
}
