// SPDX-License-Identifier: GPL-3.0-or-later
//! HTTP authentication for explicitly supplied ONVIF credentials.
//! Digest is preferred; Basic is sent only after a Basic challenge.
use openssl::{
    base64,
    hash::{hash, MessageDigest},
};
use reqwest::{
    header::{HeaderValue, AUTHORIZATION, WWW_AUTHENTICATE},
    Client, RequestBuilder, Response,
};

pub async fn send(
    client: &Client,
    request: RequestBuilder,
    username: Option<&str>,
    password: Option<&str>,
) -> Result<Response, String> {
    let Some(username) = username else {
        return request
            .send()
            .await
            .map_err(|_| "ONVIF request failed".to_string());
    };
    let password = password.unwrap_or_default();
    let request = request
        .build()
        .map_err(|_| "could not prepare ONVIF request".to_string())?;
    let retry = request
        .try_clone()
        .ok_or_else(|| "ONVIF request body cannot be replayed".to_string())?;
    let response = client
        .execute(request)
        .await
        .map_err(|_| "ONVIF device did not answer".to_string())?;
    if response.status() != reqwest::StatusCode::UNAUTHORIZED {
        return Ok(response);
    }
    let challenges = response
        .headers()
        .get_all(WWW_AUTHENTICATE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .collect::<Vec<_>>();
    if let Some(challenge) = challenges.iter().find(|value| has_scheme(value, "Digest")) {
        let parsed = DigestChallenge::parse(challenge)?;
        let uri = match retry.url().query() {
            Some(query) => format!("{}?{query}", retry.url().path()),
            None => retry.url().path().to_string(),
        };
        let authorization =
            parsed.authorization(username, password, retry.method().as_str(), &uri)?;
        let mut retry = retry;
        retry.headers_mut().insert(
            AUTHORIZATION,
            HeaderValue::from_str(&authorization)
                .map_err(|_| "invalid ONVIF Digest challenge".to_string())?,
        );
        return client
            .execute(retry)
            .await
            .map_err(|_| "ONVIF Digest request failed".to_string());
    }
    if challenges.iter().any(|value| has_scheme(value, "Basic")) {
        let encoded = base64::encode_block(format!("{username}:{password}").as_bytes());
        let mut retry = retry;
        retry.headers_mut().insert(
            AUTHORIZATION,
            HeaderValue::from_str(&format!("Basic {encoded}"))
                .map_err(|_| "invalid ONVIF Basic credentials".to_string())?,
        );
        return client
            .execute(retry)
            .await
            .map_err(|_| "ONVIF Basic request failed".to_string());
    }
    Err("ONVIF device did not offer supported Basic or Digest authentication".into())
}

struct DigestChallenge {
    realm: String,
    nonce: String,
    opaque: Option<String>,
    algorithm: String,
    qop_auth: bool,
}

impl DigestChallenge {
    fn parse(value: &str) -> Result<Self, String> {
        let fields = value
            .trim()
            .split_once(char::is_whitespace)
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("Digest"))
            .map(|(_, fields)| fields.trim())
            .ok_or_else(|| "invalid ONVIF Digest challenge".to_string())?;
        let mut values = std::collections::HashMap::new();
        for field in split_directives(fields) {
            let Some((key, value)) = field.split_once('=') else {
                continue;
            };
            let value = value.trim();
            let value = if value.starts_with('"') && value.ends_with('"') && value.len() >= 2 {
                value[1..value.len() - 1]
                    .replace("\\\"", "\"")
                    .replace("\\\\", "\\")
            } else {
                value.to_string()
            };
            values.insert(key.trim().to_ascii_lowercase(), value);
        }
        let realm = values
            .get("realm")
            .cloned()
            .ok_or_else(|| "Digest challenge has no realm".to_string())?;
        let nonce = values
            .get("nonce")
            .cloned()
            .ok_or_else(|| "Digest challenge has no nonce".to_string())?;
        let algorithm = values
            .get("algorithm")
            .cloned()
            .unwrap_or_else(|| "MD5".into());
        let qop_auth = values
            .get("qop")
            .is_some_and(|v| v.split(',').any(|q| q.trim().eq_ignore_ascii_case("auth")));
        if values.contains_key("qop") && !qop_auth {
            return Err("ONVIF Digest challenge does not offer qop=auth".into());
        }
        if !matches!(
            algorithm.to_ascii_uppercase().as_str(),
            "MD5" | "MD5-SESS" | "SHA-256" | "SHA-256-SESS"
        ) {
            return Err("unsupported ONVIF Digest algorithm".into());
        }
        Ok(Self {
            realm,
            nonce,
            opaque: values.get("opaque").cloned(),
            algorithm,
            qop_auth,
        })
    }

    fn authorization(
        &self,
        username: &str,
        password: &str,
        method: &str,
        uri: &str,
    ) -> Result<String, String> {
        let cnonce = uuid::Uuid::new_v4().simple().to_string();
        self.authorization_with_cnonce(username, password, method, uri, &cnonce)
    }

    fn authorization_with_cnonce(
        &self,
        username: &str,
        password: &str,
        method: &str,
        uri: &str,
        cnonce: &str,
    ) -> Result<String, String> {
        let algorithm = self.algorithm.to_ascii_uppercase();
        let digest = if algorithm.starts_with("SHA-256") {
            MessageDigest::sha256()
        } else {
            MessageDigest::md5()
        };
        let mut ha1 = hex_hash(
            digest,
            format!("{username}:{}:{password}", self.realm).as_bytes(),
        )?;
        if algorithm.ends_with("-SESS") {
            ha1 = hex_hash(digest, format!("{ha1}:{}:{cnonce}", self.nonce).as_bytes())?;
        }
        let ha2 = hex_hash(digest, format!("{method}:{uri}").as_bytes())?;
        let nc = "00000001";
        let response = if self.qop_auth {
            hex_hash(
                digest,
                format!("{ha1}:{}:{nc}:{cnonce}:auth:{ha2}", self.nonce).as_bytes(),
            )?
        } else {
            hex_hash(digest, format!("{ha1}:{}:{ha2}", self.nonce).as_bytes())?
        };
        let mut header = format!(
            "Digest username=\"{}\", realm=\"{}\", nonce=\"{}\", uri=\"{}\", response=\"{}\", algorithm={}",
            quote(username),
            quote(&self.realm),
            quote(&self.nonce),
            quote(uri),
            response,
            self.algorithm
        );
        if self.qop_auth {
            header.push_str(&format!(", qop=auth, nc={nc}, cnonce=\"{cnonce}\""));
        } else if algorithm.ends_with("-SESS") {
            header.push_str(&format!(", cnonce=\"{cnonce}\""));
        }
        if let Some(opaque) = &self.opaque {
            header.push_str(&format!(", opaque=\"{}\"", quote(opaque)));
        }
        Ok(header)
    }
}

fn has_scheme(value: &str, expected: &str) -> bool {
    value
        .trim_start()
        .split_once(char::is_whitespace)
        .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case(expected))
}

fn quote(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn split_directives(value: &str) -> Vec<&str> {
    let mut fields = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    let mut escaped = false;
    for (index, character) in value.char_indices() {
        if escaped {
            escaped = false;
        } else if character == '\\' && quoted {
            escaped = true;
        } else if character == '"' {
            quoted = !quoted;
        } else if character == ',' && !quoted {
            fields.push(value[start..index].trim());
            start = index + 1;
        }
    }
    fields.push(value[start..].trim());
    fields
}

fn hex_hash(algorithm: MessageDigest, value: &[u8]) -> Result<String, String> {
    hash(algorithm, value)
        .map(|digest| digest.iter().map(|byte| format!("{byte:02x}")).collect())
        .map_err(|_| "could not calculate ONVIF Digest response".to_string())
}

#[cfg(test)]
mod tests {
    use super::{has_scheme, split_directives, DigestChallenge};

    #[test]
    fn authentication_scheme_is_case_insensitive() {
        assert!(has_scheme("digest realm=\"cam\"", "Digest"));
        assert!(has_scheme(" BASIC realm=\"cam\"", "Basic"));
        assert!(!has_scheme("Bearer token", "Digest"));
        assert!(DigestChallenge::parse("digest realm=\"cam\", nonce=\"n\"").is_ok());
    }

    #[test]
    fn splits_quoted_qop_and_realm_commas() {
        assert_eq!(
            split_directives(r#"realm="camera, west", nonce="abc", qop="auth,auth-int""#).len(),
            3
        );
    }

    #[test]
    fn matches_rfc_digest_vector() {
        let challenge = DigestChallenge::parse(
            r#"Digest realm="http-auth@example.org", qop="auth,auth-int", algorithm=MD5, nonce="7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v", opaque="FQhe/qaU925kfnzjCev0ciny7QMkPqMAFRtzCUYo5tdS""#,
        )
        .unwrap();
        let header = challenge
            .authorization_with_cnonce(
                "Mufasa",
                "Circle of Life",
                "GET",
                "/dir/index.html",
                "f2/wE4q74E6zIJEtWaHKaf5wv/H5QzzpXusqGemxURZJ",
            )
            .unwrap();
        assert!(header.contains("8ca523f5e9506fed4657c9700eebdbec"));
    }

    #[test]
    fn rejects_auth_int_only() {
        assert!(
            DigestChallenge::parse(r#"Digest realm="cam", nonce="n", qop="auth-int""#).is_err()
        );
    }
}
