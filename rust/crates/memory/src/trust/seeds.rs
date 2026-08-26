/// Curated initial trust domain seed definitions.
/// Categorized into 5 confidence tiers from Authoritative (10.0) to Low/Untrusted (1.0).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustTier {
    Authoritative, // Tier 1 (9.0 - 10.0)
    Trusted,       // Tier 2 (7.5 - 8.9)
    Community,     // Tier 3 (5.5 - 7.4)
    Unverified,    // Tier 4 (4.0 - 5.4)
    LowTrust,      // Tier 5 (1.0 - 3.9)
}

impl TrustTier {
    pub fn from_score(score: f64) -> Self {
        if score >= 9.0 {
            TrustTier::Authoritative
        } else if score >= 7.5 {
            TrustTier::Trusted
        } else if score >= 5.5 {
            TrustTier::Community
        } else if score >= 4.0 {
            TrustTier::Unverified
        } else {
            TrustTier::LowTrust
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            TrustTier::Authoritative => "Authoritative",
            TrustTier::Trusted => "Trusted",
            TrustTier::Community => "Community",
            TrustTier::Unverified => "Unverified",
            TrustTier::LowTrust => "Low Trust",
        }
    }

    pub fn badge_color_hex(&self) -> &'static str {
        match self {
            TrustTier::Authoritative => "#22C55E", // Green
            TrustTier::Trusted => "#4A9EFF",       // Cyan/Blue
            TrustTier::Community => "#F59E0B",     // Amber
            TrustTier::Unverified => "#9CA3AF",    // Neutral Gray
            TrustTier::LowTrust => "#EF4444",      // Red
        }
    }
}

/// Returns curated default trust seeds: (domain, trust_score, initial_rating_weight)
pub fn get_curated_seed_domains() -> Vec<(&'static str, f64, i64)> {
    vec![
        // Tier 1: Official Documentation, Academic & Engineering Standards (9.0 - 10.0)
        ("doc.rust-lang.org", 10.0, 50),
        ("rust-lang.org", 9.8, 40),
        ("developer.mozilla.org", 9.8, 50),
        ("w3.org", 9.7, 40),
        ("ietf.org", 9.7, 40),
        ("rfc-editor.org", 9.8, 40),
        ("arxiv.org", 9.6, 50),
        ("kernel.org", 9.8, 40),
        ("docs.python.org", 9.7, 40),
        ("docs.microsoft.com", 9.5, 40),
        ("learn.microsoft.com", 9.5, 40),
        ("docs.oracle.com", 9.3, 30),
        ("developer.apple.com", 9.5, 40),
        ("developer.android.com", 9.5, 40),
        ("en.wikipedia.org", 9.2, 50),
        ("wikipedia.org", 9.2, 50),
        ("github.com", 9.1, 45),
        ("gitlab.com", 9.0, 30),
        ("nature.com", 9.5, 40),
        ("science.org", 9.5, 40),
        ("ieee.org", 9.4, 35),
        ("acm.org", 9.4, 35),
        ("crates.io", 9.3, 35),
        ("docs.rs", 9.6, 45),
        ("pkg.go.dev", 9.5, 40),
        ("pypi.org", 9.0, 30),
        ("npmjs.com", 8.8, 30),
        ("pub.dev", 9.3, 40),
        // Tier 2: Verified Technical Publications & Reputable Tech Media (7.5 - 8.9)
        ("stackoverflow.com", 8.8, 40),
        ("stackexchange.com", 8.7, 35),
        ("reuters.com", 8.8, 35),
        ("apnews.com", 8.8, 35),
        ("arstechnica.com", 8.5, 30),
        ("anandtech.com", 8.6, 30),
        ("tomshardware.com", 8.2, 25),
        ("phoronix.com", 8.5, 30),
        ("bleepingcomputer.com", 8.4, 25),
        ("theverge.com", 7.8, 25),
        ("wired.com", 7.8, 20),
        ("techcrunch.com", 7.6, 20),
        ("news.ycombinator.com", 8.5, 35),
        ("lobste.rs", 8.6, 30),
        ("martinfowler.com", 9.0, 30),
        ("danluu.com", 8.9, 20),
        ("huggingface.co", 8.8, 35),
        ("ollama.com", 8.7, 25),
        // Tier 3: Community Content, Multi-Author Tech Blogs & Aggregators (5.5 - 7.4)
        ("dev.to", 7.0, 20),
        ("medium.com", 6.2, 25),
        ("hashnode.dev", 6.8, 15),
        ("reddit.com", 6.5, 30),
        ("superuser.com", 7.5, 20),
        ("serverfault.com", 7.8, 20),
        ("askubuntu.com", 8.0, 20),
        ("quora.com", 5.2, 20),
        ("geeksforgeeks.org", 6.4, 20),
        ("w3schools.com", 6.5, 20),
        ("freecodecamp.org", 7.4, 25),
        ("baeldung.com", 7.5, 20),
        // Tier 4: Broad Social / Forum / Unverified (4.0 - 5.4)
        ("x.com", 5.0, 15),
        ("twitter.com", 5.0, 15),
        ("linkedin.com", 5.5, 15),
        ("youtube.com", 6.0, 20),
        ("pinterest.com", 4.0, 10),
        // Tier 5: Known Scraper, Low Quality & Content Mills (1.0 - 3.9)
        ("contentfarm.example", 1.5, 10),
        ("scraped-docs.example", 2.0, 10),
        ("ezinearticles.com", 2.5, 15),
        ("expertvillage.com", 2.0, 10),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_curated_seeds_integrity() {
        let seeds = get_curated_seed_domains();
        assert!(seeds.len() > 30);
        for (domain, score, weight) in seeds {
            assert!(!domain.is_empty());
            assert!(
                (1.0..=10.0).contains(&score),
                "Invalid score for {}",
                domain
            );
            assert!(weight > 0);
        }
    }

    #[test]
    fn test_trust_tier_ranges() {
        assert_eq!(TrustTier::from_score(9.5), TrustTier::Authoritative);
        assert_eq!(TrustTier::from_score(8.0), TrustTier::Trusted);
        assert_eq!(TrustTier::from_score(6.0), TrustTier::Community);
        assert_eq!(TrustTier::from_score(4.5), TrustTier::Unverified);
        assert_eq!(TrustTier::from_score(2.0), TrustTier::LowTrust);
    }
}
