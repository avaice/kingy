//! スマートフォンに頼むこと（CTAP2 の authenticatorMakeCredential と authenticatorGetAssertion）
use crate::cbor::{self, Value, Writer};
use alloc::string::String;
use alloc::vec::Vec;
use sha2::{Digest, Sha256};

const MAKE_CREDENTIAL: u8 = 1;
const GET_ASSERTION: u8 = 2;

const CREDENTIAL_EXCLUDED: u8 = 0x19;
const UNSUPPORTED_ALGORITHM: u8 = 0x26;

const FLAGS: usize = 32; // authenticator data の中の位置
const USER_PRESENT: u8 = 1 << 0;
const USER_VERIFIED: u8 = 1 << 2;

pub struct User {
    pub id: Vec<u8>,
    pub name: String,
    pub display_name: String,
}

pub struct Create {
    pub rp_name: String,
    pub user: User,
    pub algorithms: Vec<i64>,
    pub discoverable: bool,
}

pub struct Request {
    pub rp_id: String,
    pub client_data_hash: [u8; 32],
    pub credentials: Vec<Vec<u8>>, // 作るときは、すでにあれば断るもの。使うときは、使ってよいもの（空なら何でもよい）
    pub verify: bool,              // 画面のロックの解除を求める
    pub must_verify: bool,         // 解除していない答えを受け取らない
    pub create: Option<Create>,    // None なら使う
}

#[derive(Debug, PartialEq)]
pub enum Answer {
    Created { format: String, data: Vec<u8>, statement: Vec<u8> }, // statement は CBOR のまま
    Used { credential: Vec<u8>, data: Vec<u8>, signature: Vec<u8>, user: Option<Vec<u8>> },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Refusal {
    Excluded,    // すでに登録してある
    Unsupported, // 使える署名の種類がない
    Declined,    // 利用者がやめた、使えるパスキーがないなど
    Broken,      // 答えが正しくない
}

fn credentials(out: &mut Writer, list: &[Vec<u8>]) {
    out.array(list.len());
    for id in list {
        out.map(2).text("id").bytes(id).text("type").text("public-key");
    }
}

impl Request {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Writer::default();
        let listed = !self.credentials.is_empty();
        let Some(create) = &self.create else {
            out.0.push(GET_ASSERTION);
            out.map(2 + listed as usize + self.verify as usize);
            out.int(1).text(&self.rp_id).int(2).bytes(&self.client_data_hash);
            if listed {
                credentials(out.int(3), &self.credentials);
            }
            if self.verify {
                out.int(5).map(1).text("uv").bool(true);
            }
            return out.0;
        };
        let options = [("rk", create.discoverable), ("uv", self.verify)];
        let chosen = options.iter().filter(|(_, on)| *on).count();
        out.0.push(MAKE_CREDENTIAL);
        out.map(4 + listed as usize + (chosen > 0) as usize);
        out.int(1).bytes(&self.client_data_hash);
        out.int(2).map(2).text("id").text(&self.rp_id).text("name").text(&create.rp_name);
        out.int(3).map(3).text("id").bytes(&create.user.id).text("name").text(&create.user.name).text("displayName").text(&create.user.display_name);
        out.int(4).array(create.algorithms.len());
        for &algorithm in &create.algorithms {
            out.map(2).text("alg").int(algorithm).text("type").text("public-key");
        }
        if listed {
            credentials(out.int(5), &self.credentials);
        }
        if chosen > 0 {
            out.int(7).map(chosen);
            for (name, _) in options.iter().filter(|(_, on)| *on) {
                out.text(name).bool(true);
            }
        }
        out.0
    }

    pub fn decode(&self, answer: &[u8]) -> Result<Answer, Refusal> {
        let (&status, body) = answer.split_first().ok_or(Refusal::Broken)?;
        match status {
            0 => self.read(body).ok_or(Refusal::Broken),
            CREDENTIAL_EXCLUDED => Err(Refusal::Excluded),
            UNSUPPORTED_ALGORITHM => Err(Refusal::Unsupported),
            _ => Err(Refusal::Declined),
        }
    }

    fn read(&self, body: &[u8]) -> Option<Answer> {
        let (answer, _) = cbor::read(body)?;
        let data = answer.get(2)?.bytes()?.to_vec();
        let flags = *data.get(FLAGS)?;
        let needed = USER_PRESENT | if self.must_verify { USER_VERIFIED } else { 0 };
        if data[..FLAGS] != *Sha256::digest(&self.rp_id) || flags & needed != needed {
            return None;
        }
        if self.create.is_some() {
            let format = answer.get(1)?.text()?.into();
            return Some(Answer::Created { format, data, statement: statement(body)?.to_vec() });
        }
        let credential = match answer.get(1).and_then(|credential| credential.name("id")) {
            Some(id) => id.bytes()?.to_vec(),
            None if self.credentials.len() == 1 => self.credentials[0].clone(), // 1 つだけ頼んだときは、省いてよい
            None => return None,
        };
        if !self.credentials.is_empty() && !self.credentials.contains(&credential) {
            return None;
        }
        let user = answer.get(4).and_then(|user| user.name("id")).and_then(Value::bytes).map(<[u8]>::to_vec);
        Some(Answer::Used { credential, data, signature: answer.get(3)?.bytes()?.to_vec(), user })
    }
}

/// 一番外の map の、キーが 3 の値。署名の証明書などが入っているので、書き直さずにそのまま渡す
fn statement(body: &[u8]) -> Option<&[u8]> {
    let count = body.first()?.checked_sub(0xA0).filter(|&count| count < 24)?;
    let mut rest = &body[1..];
    for _ in 0..count {
        let (key, value) = cbor::read(rest)?;
        rest = cbor::read(value)?.1;
        if key == Value::Int(3) {
            return Some(&value[..value.len() - rest.len()]);
        }
    }
    None
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use alloc::vec;

    pub(crate) fn request(create: bool) -> Request {
        let user = User { id: vec![1], name: "a".into(), display_name: "b".into() };
        Request {
            rp_id: "example.com".into(),
            client_data_hash: [9; 32],
            credentials: vec![vec![5, 6]],
            verify: true,
            must_verify: true,
            create: create.then(|| Create { rp_name: "E".into(), user, algorithms: vec![-7, -257], discoverable: true }),
        }
    }

    fn data(flags: u8) -> Vec<u8> {
        [&Sha256::digest("example.com")[..], &[flags, 0, 0, 0, 0]].concat()
    }

    pub(crate) fn used(flags: u8, credential: &[u8]) -> Vec<u8> {
        let mut out = Writer(vec![0]);
        out.map(3).int(1).map(2).text("id").bytes(credential).text("type").text("public-key");
        out.int(2).bytes(&data(flags)).int(3).bytes(&[7]);
        out.0
    }

    #[test]
    fn encodes_requests() {
        let bytes = request(true).encode();
        assert_eq!(bytes[0], 1);
        let (value, rest) = cbor::read(&bytes[1..]).unwrap();
        assert!(rest.is_empty());
        assert_eq!(value.get(3).unwrap().name("displayName").unwrap().text(), Some("b"));
        assert_eq!(value.get(7).unwrap().name("rk"), Some(&Value::Bool(true)));
        let bytes = request(false).encode();
        let (value, rest) = cbor::read(&bytes[1..]).unwrap();
        assert!(bytes[0] == 2 && rest.is_empty());
        assert_eq!(value.get(1).unwrap().text(), Some("example.com"));
    }

    #[test]
    fn checks_answers() {
        let ask = request(false);
        assert!(matches!(ask.decode(&used(5, &[5, 6])), Ok(Answer::Used { credential, user: None, .. }) if credential == [5, 6]));
        assert_eq!(ask.decode(&used(1, &[5, 6])), Err(Refusal::Broken), "画面のロックを解除していない");
        assert_eq!(ask.decode(&used(5, &[1])), Err(Refusal::Broken), "頼んでいないパスキー");
        assert_eq!(ask.decode(&[0x2E]), Err(Refusal::Declined));
        assert_eq!(ask.decode(&[0x19]), Err(Refusal::Excluded));
        assert_eq!(ask.decode(&[]), Err(Refusal::Broken));
    }

    #[test]
    fn keeps_statement_as_is() {
        let mut out = Writer(vec![0]);
        out.map(3).int(1).text("packed").int(2).bytes(&data(5)).int(3).map(1).text("alg").int(-7);
        let statement = vec![0xA1, 0x63, b'a', b'l', b'g', 0x26];
        assert_eq!(request(true).decode(&out.0), Ok(Answer::Created { format: "packed".into(), data: data(5), statement }));
    }
}
