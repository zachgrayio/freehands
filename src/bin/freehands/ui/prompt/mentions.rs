//! Both filesystem indexes arrive sorted by display path. Keep that order
//! within each rank without allocating or sorting the full set of matches.
pub struct Candidate {
    path: String,
    folded: Option<String>,
    basename: usize,
}
impl From<String> for Candidate {
    fn from(path: String) -> Self {
        let folded = (!path.is_ascii() || path.bytes().any(|b| b.is_ascii_uppercase()))
            .then(|| path.to_lowercase());
        let basename = folded
            .as_ref()
            .unwrap_or(&path)
            .rfind('/')
            .map_or(0, |i| i + 1);
        Self {
            path,
            folded,
            basename,
        }
    }
}
impl From<&str> for Candidate {
    fn from(path: &str) -> Self {
        Self::from(path.to_owned())
    }
}

pub(super) fn top(paths: &[Candidate], query: &str) -> Vec<String> {
    let q = query.to_lowercase();
    let mut groups: [Vec<&str>; 4] = Default::default();
    for file in paths {
        let path = file.folded.as_ref().unwrap_or(&file.path);
        let name = &path[file.basename..];
        let rank = if name == q {
            0
        } else if name.starts_with(&q) {
            1
        } else if name.contains(&q) {
            2
        } else if path.contains(&q) {
            3
        } else {
            continue;
        };
        if groups[rank].len() < 20 {
            groups[rank].push(&file.path);
        }
        if groups[0].len() == 20 || (q.is_empty() && groups[1].len() == 20) {
            break;
        }
    }
    groups
        .into_iter()
        .flatten()
        .take(20)
        .map(|p| format!("@{p}"))
        .collect()
}
