//! Package installers: pip, uv, npm, pnpm, yarn, cargo, go.

use super::Filtered;

lazy_re!(
    NOISE_RE,
    r"^\s*(Collecting|Downloading|Using cached|Installing collected packages|Obtaining|Preparing metadata|Building wheel|Created wheel|Stored in directory|Getting requirements|Installing build dependencies|Running setup\.py|Downloaded|Compiling|Updating|Locking|Adding|Fresh|Unpacking|Packaging|Resolved|Prepared|Audited)\b|^npm (http|timing|verb|sill)\b|^(Progress: resolved|Packages: \+|\+{3,}|Lockfile is up to date)|^\[\d/\d\] |^info |^go: downloading "
);
lazy_re!(SATISFIED_RE, r"^Requirement already satisfied:");
lazy_re!(NPM_DEPRECATED_RE, r"^npm (warn|WARN) deprecated\b");

pub fn pkg(lines: Vec<String>) -> Filtered {
    let mut out = Vec::new();
    let mut satisfied = 0usize;
    let mut deprecated = 0usize;
    let mut lossy = false;
    const KEEP_DEPRECATED: usize = 5;

    for l in lines {
        if NOISE_RE.is_match(&l) {
            continue;
        }
        if SATISFIED_RE.is_match(&l) {
            satisfied += 1;
            continue;
        }
        if NPM_DEPRECATED_RE.is_match(&l) {
            deprecated += 1;
            if deprecated > KEEP_DEPRECATED {
                lossy = true;
                continue;
            }
        }
        out.push(l);
    }
    if satisfied > 0 {
        out.push(format!(
            "Requirement already satisfied: {satisfied} packages"
        ));
    }
    if deprecated > KEEP_DEPRECATED {
        out.push(format!(
            "... +{} more npm deprecation warnings",
            deprecated - KEEP_DEPRECATED
        ));
    }
    Filtered { lines: out, lossy }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(s: &str) -> Vec<String> {
        s.lines().map(String::from).collect()
    }

    #[test]
    fn pip_install_is_summarized() {
        let f = pkg(lines(
            "Collecting requests\n  Downloading requests-2.0.whl (60 kB)\nRequirement already satisfied: idna in /x\nRequirement already satisfied: certifi in /x\nInstalling collected packages: requests\nSuccessfully installed requests-2.0",
        ));
        assert_eq!(
            f.lines,
            vec![
                "Successfully installed requests-2.0",
                "Requirement already satisfied: 2 packages"
            ]
        );
    }

    #[test]
    fn keeps_errors() {
        let f = pkg(lines(
            "Collecting nope\nERROR: Could not find a version that satisfies the requirement nope",
        ));
        assert_eq!(f.lines.len(), 1);
        assert!(f.lines[0].starts_with("ERROR:"));
    }

    #[test]
    fn caps_npm_deprecations() {
        let input: String = (0..9)
            .map(|i| format!("npm warn deprecated pkg{i}@1: old\n"))
            .collect();
        let f = pkg(lines(&input));
        assert!(f.lossy);
        assert!(f.lines.last().unwrap().contains("+4 more"));
    }
}
