//! Spots API keys, tokens and private keys in copied text.
//!
//! Abajoue never keeps a secret: a copy that holds one anywhere (a pasted
//! `.env` file, a snippet with a key in it) is dropped whole. Detection looks
//! for the shapes of well-known credentials (a vendor prefix, then a long
//! enough run of the right characters), not for "random-looking" strings, so
//! ordinary text, hashes and UUIDs are left alone.
//!
//! Only the kind of secret is ever reported, never a fragment of it, so the
//! result is safe to log.

use std::fmt;
use std::sync::LazyLock;

use regex::RegexSet;

/// What kind of credential was found. [`label`](SecretKind::label) is what
/// ends up in the logs.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SecretKind {
    Anthropic,
    OpenAi,
    Google,
    GitHub,
    GitLab,
    AwsAccessKey,
    AwsSecretKey,
    Stripe,
    Slack,
    SendGrid,
    HuggingFace,
    Groq,
    Xai,
    Npm,
    PrivateKey,
    Jwt,
    UrlPassword,
}

impl SecretKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Anthropic => "Anthropic API key",
            Self::OpenAi => "OpenAI API key",
            Self::Google => "Google API key",
            Self::GitHub => "GitHub token",
            Self::GitLab => "GitLab token",
            Self::AwsAccessKey => "AWS access key id",
            Self::AwsSecretKey => "AWS secret access key",
            Self::Stripe => "Stripe key",
            Self::Slack => "Slack token",
            Self::SendGrid => "SendGrid API key",
            Self::HuggingFace => "Hugging Face token",
            Self::Groq => "Groq API key",
            Self::Xai => "xAI API key",
            Self::Npm => "npm token",
            Self::PrivateKey => "private key",
            Self::Jwt => "JWT",
            Self::UrlPassword => "URL with a password",
        }
    }
}

impl fmt::Display for SecretKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Prints the label too, so `Secret(Anthropic API key)` reads well in logs.
impl fmt::Debug for SecretKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Something that cannot be part of a token, so a credential must not start
/// right after a letter or a digit (`disk-…` is not `sk-…`). An underscore
/// counts as a separator: `MY_KEY_ghp_…` still holds a GitHub token.
const BEFORE: &str = "(?:^|[^0-9A-Za-z])";
/// Same, for credentials of a fixed length.
const AFTER: &str = "(?:$|[^0-9A-Za-z])";
/// What follows a prefix that only credentials use (`sk-ant-`, `github_pat_`…):
/// at least 10 characters, anything but spaces. A key masked with dots (`sk-ant-a••••`, as some
/// apps show it), cut short, or mistyped is dropped all the same: nothing
/// ordinary starts that way. Short prefixes that also appear in plain code
/// (`hf_hub_download`, `npm_config_…`) keep the strict shape instead.
const ANY: &str = r"\S{10,}";

/// Most specific first: the first rule that matches names the kind.
///
/// Minimum lengths sit a bit under the real ones, so a truncated key is still
/// caught, but far above what a word or an identifier would reach.
static RULES: LazyLock<(Vec<SecretKind>, RegexSet)> = LazyLock::new(|| {
    let rules: Vec<(SecretKind, String)> = vec![
        (
            SecretKind::PrivateKey,
            "-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----".into(),
        ),
        (SecretKind::Anthropic, format!("{BEFORE}sk-ant-{ANY}")),
        (
            SecretKind::OpenAi,
            format!("{BEFORE}sk-(?:proj|svcacct|admin)-{ANY}"),
        ),
        // Legacy keys: `sk-` and 48 letters or digits, nothing else.
        (SecretKind::OpenAi, format!("{BEFORE}sk-[A-Za-z0-9]{{48}}")),
        (
            SecretKind::Google,
            format!("{BEFORE}AIza[0-9A-Za-z_-]{{35}}"),
        ),
        (
            SecretKind::GitHub,
            format!("{BEFORE}gh[pousr]_[A-Za-z0-9]{{36,}}"),
        ),
        (SecretKind::GitHub, format!("{BEFORE}github_pat_{ANY}")),
        (SecretKind::GitLab, format!("{BEFORE}glpat-{ANY}")),
        (
            SecretKind::AwsAccessKey,
            format!("{BEFORE}(?:AKIA|ASIA)[0-9A-Z]{{16}}{AFTER}"),
        ),
        // The secret half of an AWS key pair has no prefix of its own: it is
        // only recognized next to its name.
        (
            SecretKind::AwsSecretKey,
            r#"(?i)aws_?secret_?(?:access_?)?key["']?\s*[:=]\s*["']?[A-Za-z0-9/+=]{40}"#.into(),
        ),
        (
            SecretKind::Stripe,
            format!("{BEFORE}[sr]k_(?:live|test)_{ANY}"),
        ),
        (SecretKind::Slack, format!("{BEFORE}xox[abprs]-{ANY}")),
        (
            SecretKind::SendGrid,
            format!("{BEFORE}SG\\.[A-Za-z0-9_-]{{22}}\\.[A-Za-z0-9_-]{{43}}"),
        ),
        (
            SecretKind::HuggingFace,
            format!("{BEFORE}hf_[A-Za-z0-9]{{34,}}"),
        ),
        (SecretKind::Groq, format!("{BEFORE}gsk_[A-Za-z0-9]{{40,}}")),
        (SecretKind::Xai, format!("{BEFORE}xai-[A-Za-z0-9_-]{{50,}}")),
        (SecretKind::Npm, format!("{BEFORE}npm_[A-Za-z0-9]{{36,}}")),
        // Header, payload and signature, each base64url. Both header and
        // payload are JSON objects, which is why they start with `eyJ`.
        (
            SecretKind::Jwt,
            format!(
                "{BEFORE}eyJ[A-Za-z0-9_-]{{8,}}\\.eyJ[A-Za-z0-9_-]{{8,}}\\.[A-Za-z0-9_-]{{8,}}"
            ),
        ),
        // `scheme://user:password@host`. `https://user@host` has no password,
        // and a `/`, `?` or `#` ends the part before the `@`, so
        // `http://host:8080/@name` is not a login either.
        (
            SecretKind::UrlPassword,
            "[A-Za-z][A-Za-z0-9+.-]*://[^\\s/:@?#]+:[^\\s/@?#]+@[^\\s/?#]".into(),
        ),
    ];
    let kinds = rules.iter().map(|(kind, _)| *kind).collect();
    let set = RegexSet::new(rules.iter().map(|(_, pattern)| pattern))
        .expect("secret patterns are valid regular expressions");
    (kinds, set)
});

/// The kind of secret `text` holds, if any. The whole text is searched: a
/// key in the middle of a pasted file counts.
pub fn detect(text: &str) -> Option<SecretKind> {
    let (kinds, set) = &*RULES;
    set.matches(text).iter().next().map(|index| kinds[index])
}

#[cfg(test)]
mod tests {
    //! Every fake secret is built at run time from small pieces: a realistic
    //! literal key in the source would be flagged by secret scanners (and
    //! block a push), even though it opens nothing.

    use super::*;

    /// `len` characters of a made-up token body, with upper case, lower case
    /// and digits like the real ones.
    fn body(len: usize) -> String {
        "a1B2c3D4e5F6".chars().cycle().take(len).collect()
    }

    /// One made-up credential of each shape, with the kind it must give.
    fn samples() -> Vec<(SecretKind, String)> {
        let pem = |label: &str| format!("-----BEGIN {label}PRIVATE KEY-----\n{}", body(64));
        vec![
            (SecretKind::Anthropic, format!("sk-ant-api03-{}", body(93))),
            (SecretKind::Anthropic, format!("sk-ant-{}", body(24))),
            (SecretKind::OpenAi, format!("sk-proj-{}", body(80))),
            (SecretKind::OpenAi, format!("sk-svcacct-{}", body(60))),
            (SecretKind::OpenAi, format!("sk-admin-{}", body(60))),
            (SecretKind::OpenAi, format!("sk-{}", body(48))),
            (SecretKind::Google, format!("AIza{}", body(35))),
            (SecretKind::GitHub, format!("ghp_{}", body(36))),
            (SecretKind::GitHub, format!("gho_{}", body(36))),
            (SecretKind::GitHub, format!("ghu_{}", body(36))),
            (SecretKind::GitHub, format!("ghs_{}", body(36))),
            (SecretKind::GitHub, format!("ghr_{}", body(36))),
            (
                SecretKind::GitHub,
                format!("github_pat_{}_{}", body(22), body(59)),
            ),
            (SecretKind::GitLab, format!("glpat-{}", body(20))),
            (
                SecretKind::AwsAccessKey,
                format!("AKIA{}", "Q7ZX3KM9PW2LD4RT"),
            ),
            (
                SecretKind::AwsAccessKey,
                format!("ASIA{}", "Q7ZX3KM9PW2LD4RT"),
            ),
            (
                SecretKind::AwsSecretKey,
                format!("aws_secret_access_key = {}", body(40)),
            ),
            (SecretKind::Stripe, format!("sk_live_{}", body(24))),
            (SecretKind::Stripe, format!("sk_test_{}", body(24))),
            (SecretKind::Stripe, format!("rk_live_{}", body(24))),
            (SecretKind::Stripe, format!("rk_test_{}", body(24))),
            (
                SecretKind::Slack,
                format!("xoxb-{}-{}-{}", 1_234_567_890, 987_654_321, body(24)),
            ),
            (SecretKind::Slack, format!("xoxa-{}", body(30))),
            (SecretKind::Slack, format!("xoxp-{}", body(30))),
            (SecretKind::Slack, format!("xoxr-{}", body(30))),
            (SecretKind::Slack, format!("xoxs-{}", body(30))),
            (
                SecretKind::SendGrid,
                format!("SG.{}.{}", body(22), body(43)),
            ),
            (SecretKind::HuggingFace, format!("hf_{}", body(34))),
            (SecretKind::Groq, format!("gsk_{}", body(52))),
            (SecretKind::Xai, format!("xai-{}", body(80))),
            (SecretKind::Npm, format!("npm_{}", body(36))),
            (SecretKind::PrivateKey, pem("")),
            (SecretKind::PrivateKey, pem("RSA ")),
            (SecretKind::PrivateKey, pem("EC ")),
            (SecretKind::PrivateKey, pem("ENCRYPTED ")),
            (SecretKind::PrivateKey, pem("OPENSSH ")),
            (
                SecretKind::PrivateKey,
                format!("-----BEGIN PGP PRIVATE KEY BLOCK-----\n\n{}", body(64)),
            ),
            (
                SecretKind::Jwt,
                format!("eyJ{}.eyJ{}.{}", body(17), body(40), body(43)),
            ),
            (
                SecretKind::UrlPassword,
                format!("{}://app:{}@db.internal:5432/prod", "postgres", "hunter2"),
            ),
            (
                SecretKind::UrlPassword,
                format!("{}://{}:{}@cache.example.com", "redis", "default", body(20)),
            ),
            (
                SecretKind::UrlPassword,
                format!("{}://user:pass@host", "https"),
            ),
        ]
    }

    #[test]
    fn each_kind_is_detected_on_its_own() {
        for (kind, secret) in samples() {
            assert_eq!(
                detect(&secret),
                Some(kind),
                "{} sample of {} chars",
                kind.label(),
                secret.len()
            );
        }
    }

    #[test]
    fn every_kind_has_a_sample() {
        let covered: Vec<_> = samples().into_iter().map(|(kind, _)| kind).collect();
        let all = [
            SecretKind::Anthropic,
            SecretKind::OpenAi,
            SecretKind::Google,
            SecretKind::GitHub,
            SecretKind::GitLab,
            SecretKind::AwsAccessKey,
            SecretKind::AwsSecretKey,
            SecretKind::Stripe,
            SecretKind::Slack,
            SecretKind::SendGrid,
            SecretKind::HuggingFace,
            SecretKind::Groq,
            SecretKind::Xai,
            SecretKind::Npm,
            SecretKind::PrivateKey,
            SecretKind::Jwt,
            SecretKind::UrlPassword,
        ];
        for kind in all {
            assert!(covered.contains(&kind), "no sample for {kind}");
        }
    }

    #[test]
    fn a_secret_anywhere_in_the_text_counts() {
        for (kind, secret) in samples() {
            let env_file = format!("# prod\nDEBUG=false\nAPI_KEY={secret}\nPORT=8080\n");
            assert_eq!(detect(&env_file), Some(kind), "{kind} in an .env file");

            let code = format!("const client = new Client({{ apiKey: \"{secret}\" }});");
            assert_eq!(detect(&code), Some(kind), "{kind} in code");

            let prose = format!("Voici la clé : {secret}, ne la partage pas.");
            assert_eq!(detect(&prose), Some(kind), "{kind} in a sentence");

            let glued = format!("MY_KEY_{secret}");
            assert_eq!(detect(&glued), Some(kind), "{kind} after an underscore");
        }
    }

    #[test]
    fn a_vendor_key_is_named_before_a_url_password() {
        let text = format!("{}://u:p@h and ghp_{}", "postgres", body(36));
        assert_eq!(detect(&text), Some(SecretKind::GitHub));
    }

    #[test]
    fn labels_read_well_in_logs() {
        assert_eq!(SecretKind::Anthropic.label(), "Anthropic API key");
        assert_eq!(format!("{:?}", SecretKind::GitHub), "GitHub token");
        assert_eq!(
            format!("{:?}", Some(SecretKind::PrivateKey)),
            "Some(private key)"
        );
    }

    #[test]
    fn french_prose_is_left_alone() {
        for text in [
            "Réunion déplacée à jeudi 14h, salle Bergson. Pense à reprendre le compte-rendu.",
            "Les abajoues sont des poches extensibles situées dans les joues de certains rongeurs.",
            "Le disk-based storage est plus lent : prévoir une clé USB et un mot de passe fort.",
            "Ma clé d'API est stockée dans le gestionnaire de mots de passe, pas ici.",
            "J'ai demandé le mot de passe à Paul : il m'a répondu que c'était secret.",
            "Rendez-vous à 12:30@Bergson ou sur https://exemple.fr/agenda?jour=lundi",
        ] {
            assert_eq!(detect(text), None, "{text}");
        }
    }

    #[test]
    fn masked_cut_or_mistyped_keys_with_a_telling_prefix_count() {
        // As copied from an app that hides the middle of a key, or typed by
        // hand with letters a real key never has.
        let dots = "\u{2022}".repeat(36);
        for (kind, text) in [
            (SecretKind::Anthropic, format!("sk-ant-a{dots}")),
            (
                SecretKind::Anthropic,
                format!("sk-ant-{}", "asdads\u{15f}ldk123kl\u{15f}123"),
            ),
            (
                SecretKind::OpenAi,
                format!("sk-proj-{}...{}", body(6), body(4)),
            ),
            (SecretKind::GitHub, format!("github_pat_{}", body(12))),
            (SecretKind::GitLab, format!("glpat-{dots}")),
            (SecretKind::Stripe, format!("sk_live_{}\u{2026}", body(9))),
            (SecretKind::Slack, format!("xoxb-{}", body(10))),
        ] {
            assert_eq!(detect(&text), Some(kind), "{text}");
        }
    }

    #[test]
    fn code_with_short_or_unrelated_prefixes_is_left_alone() {
        for text in [
            "pip install sk-learn && python -c 'import sklearn'",
            "from sklearn.model_selection import train_test_split",
            "let key = \"sk-abc123\";",
            "sk-ant-short",
            "sk-proj-tooshort",
            "const risk-assessment = 1; const task-runner = 2;",
            "ghp_short",
            "AIzaSyShort",
            "glpat-short",
            "npm_install_everything_please_and_thanks_a_lot_now",
            "hf_transfer is faster; set HF_HUB_ENABLE_HF_TRANSFER=1",
            "fn xai-like() {} // gsk_ is a prefix, hf_ too",
            "export const AKIA = 'not an aws key';",
        ] {
            assert_eq!(detect(text), None, "{text}");
        }
    }

    #[test]
    fn near_misses_of_fixed_length_keys_are_left_alone() {
        // 15 and 17 characters instead of 16, a lower case tail, a key id
        // buried in a longer word.
        for text in [
            format!("AKIA{}", "Q7ZX3KM9PW2LD4R"),
            format!("AKIA{}", "Q7ZX3KM9PW2LD4RTX"),
            format!("AKIA{}", "q7zx3km9pw2ld4rt"),
            format!("xAKIA{}", "Q7ZX3KM9PW2LD4RT"),
            format!("aws_secret_access_key = {}", body(39)),
        ] {
            assert_eq!(detect(&text), None, "{text}");
        }
    }

    #[test]
    fn identifiers_hashes_and_blobs_are_left_alone() {
        let uuid = "123e4567-e89b-12d3-a456-426614174000";
        let sha1 = "da39a3ee5e6b4b0d3255bfef95601890afd80709";
        let sha256 = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let blob = format!("{}==", body(400));
        let blob_with_symbols = format!("{}+/{}/+{}=", body(120), body(120), body(60));
        for text in [
            uuid.to_owned(),
            format!("commit {sha1}"),
            format!("sha256:{sha256}"),
            format!("{uuid}, {sha1}"),
            blob,
            blob_with_symbols,
            format!("data:image/png;base64,{}", body(300)),
        ] {
            assert_eq!(detect(&text), None, "{} chars", text.len());
        }
    }

    #[test]
    fn urls_without_a_password_are_left_alone() {
        for text in [
            "https://example.com",
            "https://user@example.com/path",
            "ssh://git@github.com:2222/org/repo.git",
            "http://localhost:3000/@alice",
            "https://example.com:8080/a@b.fr",
            "https://example.com:8080?contact=a@b.fr",
            "https://example.com/login?next=/home#frag@ment",
            "git@github.com:org/repo.git",
            "mailto:alice@example.com",
            "postgres://db.internal:5432/prod",
            "https://user:@example.com",
        ] {
            assert_eq!(detect(text), None, "{text}");
        }
    }

    #[test]
    fn public_keys_and_certificates_are_left_alone() {
        for label in [
            "PUBLIC KEY",
            "CERTIFICATE",
            "CERTIFICATE REQUEST",
            "RSA PUBLIC KEY",
        ] {
            let pem = format!(
                "-----BEGIN {label}-----\n{}\n-----END {label}-----",
                body(64)
            );
            assert_eq!(detect(&pem), None, "{label}");
        }
    }

    #[test]
    fn a_markdown_table_is_left_alone() {
        let table = "\
| Nom      | Rôle        | Clé de tri |
|----------|-------------|------------|
| Alice    | Dev         | a1B2c3D4   |
| Bastien  | Design      | e5F6a1B2   |
| Camille  | Product     | c3D4e5F6   |
|----------|-------------|------------|
";
        assert_eq!(detect(table), None);
    }

    #[test]
    fn a_large_text_is_scanned_to_the_end() {
        let filler = "lorem ipsum dolor sit amet ".repeat(20_000);
        assert_eq!(detect(&filler), None);
        let secret = format!("ghp_{}", body(36));
        assert_eq!(
            detect(&format!("{filler}{secret}")),
            Some(SecretKind::GitHub)
        );
    }
}
