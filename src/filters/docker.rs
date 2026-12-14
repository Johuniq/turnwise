//! docker build / pull / push (and compose build/pull).

use super::Filtered;

lazy_re!(
    NOISE_RE,
    r"^#\d+ (\[.*\] )?(CACHED|DONE\b.*|sha256:.*|transferring.*|resolve .*|extracting.*|exporting .*|writing .*|naming to .*|\[internal\].*)$|^\s*[0-9a-f]{12}: (Pulling fs layer|Waiting|Downloading|Verifying Checksum|Download complete|Extracting|Pull complete|Preparing|Layer already exists|Pushed|Mounted from .*)\b"
);

pub fn docker(lines: Vec<String>) -> Filtered {
    Filtered::new(
        lines
            .into_iter()
            .filter(|l| !NOISE_RE.is_match(l))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_layer_chatter_keeps_errors() {
        let input = "#5 [2/4] RUN make\n#5 CACHED\n#6 DONE 1.2s\nabc123def456: Pull complete\nabc123def456: Downloading\n#7 ERROR: process \"/bin/sh -c make\" did not complete successfully: exit code: 2\nDigest: sha256:abc";
        let f = docker(input.lines().map(String::from).collect());
        let j = f.lines.join("\n");
        assert!(j.contains("#5 [2/4] RUN make"));
        assert!(j.contains("ERROR: process"));
        assert!(j.contains("Digest: sha256:abc"));
        assert!(!j.contains("CACHED"));
        assert!(!j.contains("Pull complete"));
    }
}
