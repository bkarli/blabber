use super::*;
use crate::call_rooms::CallState;
use crate::presence::{ConnectionKind, MemberView};
use crate::room::{Message, MessageContent, MessageView};
use crate::space::Member;
use serde::ser::{self, Serialize, Serializer};

#[derive(Debug)]
struct Fail(String);

impl std::fmt::Display for Fail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Fail {}

impl ser::Error for Fail {
    fn custom<T: std::fmt::Display>(msg: T) -> Self {
        Fail(msg.to_string())
    }
}

enum Value {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    Seq(Vec<Value>),
    Map(Vec<(String, Value)>),
}

impl Value {
    fn json(&self) -> String {
        match self {
            Value::Null => "null".into(),
            Value::Bool(b) => b.to_string(),
            Value::Num(n) => n.clone(),
            Value::Str(s) => format!("{s:?}"),
            Value::Seq(items) => format!("[{}]", items.iter().map(Value::json).collect::<Vec<_>>().join(",")),
            Value::Map(entries) => format!(
                "{{{}}}",
                entries.iter().map(|(k, v)| format!("{k:?}:{}", v.json())).collect::<Vec<_>>().join(",")
            ),
        }
    }
}

struct Recorder;

struct Compound {
    variant: Option<&'static str>,
    items: Vec<Value>,
    entries: Vec<(String, Value)>,
    key: Option<String>,
}

impl Compound {
    fn new(variant: Option<&'static str>) -> Self {
        Self { variant, items: Vec::new(), entries: Vec::new(), key: None }
    }

    fn wrap(self, value: Value) -> Value {
        match self.variant {
            Some(variant) => Value::Map(vec![(variant.to_string(), value)]),
            None => value,
        }
    }
}

fn record<T: Serialize + ?Sized>(value: &T) -> Value {
    value.serialize(Recorder).unwrap()
}

fn json<T: Serialize + ?Sized>(value: &T) -> String {
    record(value).json()
}

impl Serializer for Recorder {
    type Ok = Value;
    type Error = Fail;
    type SerializeSeq = Compound;
    type SerializeTuple = Compound;
    type SerializeTupleStruct = Compound;
    type SerializeTupleVariant = Compound;
    type SerializeMap = Compound;
    type SerializeStruct = Compound;
    type SerializeStructVariant = Compound;

    fn is_human_readable(&self) -> bool {
        true
    }
    fn serialize_bool(self, v: bool) -> Result<Value, Fail> {
        Ok(Value::Bool(v))
    }
    fn serialize_i8(self, v: i8) -> Result<Value, Fail> {
        Ok(Value::Num(v.to_string()))
    }
    fn serialize_i16(self, v: i16) -> Result<Value, Fail> {
        Ok(Value::Num(v.to_string()))
    }
    fn serialize_i32(self, v: i32) -> Result<Value, Fail> {
        Ok(Value::Num(v.to_string()))
    }
    fn serialize_i64(self, v: i64) -> Result<Value, Fail> {
        Ok(Value::Num(v.to_string()))
    }
    fn serialize_u8(self, v: u8) -> Result<Value, Fail> {
        Ok(Value::Num(v.to_string()))
    }
    fn serialize_u16(self, v: u16) -> Result<Value, Fail> {
        Ok(Value::Num(v.to_string()))
    }
    fn serialize_u32(self, v: u32) -> Result<Value, Fail> {
        Ok(Value::Num(v.to_string()))
    }
    fn serialize_u64(self, v: u64) -> Result<Value, Fail> {
        Ok(Value::Num(v.to_string()))
    }
    fn serialize_f32(self, v: f32) -> Result<Value, Fail> {
        Ok(Value::Num(v.to_string()))
    }
    fn serialize_f64(self, v: f64) -> Result<Value, Fail> {
        Ok(Value::Num(v.to_string()))
    }
    fn serialize_char(self, v: char) -> Result<Value, Fail> {
        Ok(Value::Str(v.to_string()))
    }
    fn serialize_str(self, v: &str) -> Result<Value, Fail> {
        Ok(Value::Str(v.to_string()))
    }
    fn serialize_bytes(self, v: &[u8]) -> Result<Value, Fail> {
        Ok(Value::Seq(v.iter().map(|b| Value::Num(b.to_string())).collect()))
    }
    fn serialize_none(self) -> Result<Value, Fail> {
        Ok(Value::Null)
    }
    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<Value, Fail> {
        value.serialize(self)
    }
    fn serialize_unit(self) -> Result<Value, Fail> {
        Ok(Value::Null)
    }
    fn serialize_unit_struct(self, _: &'static str) -> Result<Value, Fail> {
        Ok(Value::Null)
    }
    fn serialize_unit_variant(self, _: &'static str, _: u32, variant: &'static str) -> Result<Value, Fail> {
        Ok(Value::Str(variant.to_string()))
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(self, _: &'static str, value: &T) -> Result<Value, Fail> {
        value.serialize(self)
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<Value, Fail> {
        Ok(Value::Map(vec![(variant.to_string(), value.serialize(self)?)]))
    }
    fn serialize_seq(self, _: Option<usize>) -> Result<Compound, Fail> {
        Ok(Compound::new(None))
    }
    fn serialize_tuple(self, _: usize) -> Result<Compound, Fail> {
        Ok(Compound::new(None))
    }
    fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<Compound, Fail> {
        Ok(Compound::new(None))
    }
    fn serialize_tuple_variant(self, _: &'static str, _: u32, variant: &'static str, _: usize) -> Result<Compound, Fail> {
        Ok(Compound::new(Some(variant)))
    }
    fn serialize_map(self, _: Option<usize>) -> Result<Compound, Fail> {
        Ok(Compound::new(None))
    }
    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Compound, Fail> {
        Ok(Compound::new(None))
    }
    fn serialize_struct_variant(self, _: &'static str, _: u32, variant: &'static str, _: usize) -> Result<Compound, Fail> {
        Ok(Compound::new(Some(variant)))
    }
}

impl ser::SerializeSeq for Compound {
    type Ok = Value;
    type Error = Fail;
    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Fail> {
        self.items.push(value.serialize(Recorder)?);
        Ok(())
    }
    fn end(mut self) -> Result<Value, Fail> {
        let items = Value::Seq(std::mem::take(&mut self.items));
        Ok(self.wrap(items))
    }
}

impl ser::SerializeTuple for Compound {
    type Ok = Value;
    type Error = Fail;
    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Fail> {
        ser::SerializeSeq::serialize_element(self, value)
    }
    fn end(self) -> Result<Value, Fail> {
        ser::SerializeSeq::end(self)
    }
}

impl ser::SerializeTupleStruct for Compound {
    type Ok = Value;
    type Error = Fail;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Fail> {
        ser::SerializeSeq::serialize_element(self, value)
    }
    fn end(self) -> Result<Value, Fail> {
        ser::SerializeSeq::end(self)
    }
}

impl ser::SerializeTupleVariant for Compound {
    type Ok = Value;
    type Error = Fail;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Fail> {
        ser::SerializeSeq::serialize_element(self, value)
    }
    fn end(self) -> Result<Value, Fail> {
        ser::SerializeSeq::end(self)
    }
}

impl ser::SerializeMap for Compound {
    type Ok = Value;
    type Error = Fail;
    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), Fail> {
        match key.serialize(Recorder)? {
            Value::Str(key) => {
                self.key = Some(key);
                Ok(())
            }
            _ => Err(Fail("map key is not a string".into())),
        }
    }
    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Fail> {
        let key = self.key.take().ok_or_else(|| Fail("value without key".into()))?;
        self.entries.push((key, value.serialize(Recorder)?));
        Ok(())
    }
    fn end(mut self) -> Result<Value, Fail> {
        let entries = Value::Map(std::mem::take(&mut self.entries));
        Ok(self.wrap(entries))
    }
}

impl ser::SerializeStruct for Compound {
    type Ok = Value;
    type Error = Fail;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, key: &'static str, value: &T) -> Result<(), Fail> {
        self.entries.push((key.to_string(), value.serialize(Recorder)?));
        Ok(())
    }
    fn end(self) -> Result<Value, Fail> {
        ser::SerializeMap::end(self)
    }
}

impl ser::SerializeStructVariant for Compound {
    type Ok = Value;
    type Error = Fail;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, key: &'static str, value: &T) -> Result<(), Fail> {
        ser::SerializeStruct::serialize_field(self, key, value)
    }
    fn end(self) -> Result<Value, Fail> {
        ser::SerializeMap::end(self)
    }
}

const SPACE: Uuid = Uuid::from_u128(1);
const ROOM: Uuid = Uuid::from_u128(2);
const S: &str = "00000000-0000-0000-0000-000000000001";
const R: &str = "00000000-0000-0000-0000-000000000002";

fn member() -> Member {
    Member {
        author_id: "author".into(),
        endpoint_id: "endpoint".into(),
        display_name: "Alice".into(),
        joined_at: 5,
        is_relay: false,
    }
}

fn archive(status: ArchiveStatus) -> ArchiveView {
    ArchiveView {
        status,
        k: 2,
        shareholders: vec!["a".into(), "b".into()],
        available: 1,
        reopenable: false,
        fingerprint: Some("abcd efgh".into()),
    }
}

#[test]
fn every_event_carries_its_name_in_type_and_the_field_names_the_apps_read() {
    let message = MessageView {
        id: Uuid::from_u128(3),
        message: Message { author: "author".into(), content: MessageContent::Text { text: "hi".into() }, sent_at: 9 },
    };
    let view = MemberView { member: member(), is_me: true, online: false, connection: ConnectionKind::Relayed };
    let cases: Vec<(AppEvent, String)> = vec![
        (
            AppEvent::NewMessage { space_id: SPACE, room_id: ROOM, message },
            format!(r#"{{"type":"NewMessage","space_id":"{S}","room_id":"{R}","message":{{"id":"00000000-0000-0000-0000-000000000003","author":"author","content":{{"Text":{{"text":"hi"}}}},"sent_at":9}}}}"#),
        ),
        (
            AppEvent::RoomUnreadChanged { space_id: SPACE, room_id: ROOM, unread: true },
            format!(r#"{{"type":"RoomUnreadChanged","space_id":"{S}","room_id":"{R}","unread":true}}"#),
        ),
        (AppEvent::OnlineChanged { online: false }, r#"{"type":"OnlineChanged","online":false}"#.to_string()),
        (
            AppEvent::MemberChanged { space_id: SPACE, member: view },
            format!(r#"{{"type":"MemberChanged","space_id":"{S}","member":{{"author_id":"author","endpoint_id":"endpoint","display_name":"Alice","joined_at":5,"is_relay":false,"is_me":true,"online":false,"connection":"relayed"}}}}"#),
        ),
        (
            AppEvent::MemberLeft { space_id: SPACE, author_id: "author".into() },
            format!(r#"{{"type":"MemberLeft","space_id":"{S}","author_id":"author"}}"#),
        ),
        (
            AppEvent::NewRoom { space_id: SPACE, room_id: ROOM, room_name: "general".into() },
            format!(r#"{{"type":"NewRoom","space_id":"{S}","room_id":"{R}","room_name":"general"}}"#),
        ),
        (
            AppEvent::NewCallRoom { space_id: SPACE, room_id: ROOM, room_name: "voice".into() },
            format!(r#"{{"type":"NewCallRoom","space_id":"{S}","room_id":"{R}","room_name":"voice"}}"#),
        ),
        (
            AppEvent::NewCallParticipant { space_id: SPACE, room_id: ROOM, endpoint_id: "e".into() },
            format!(r#"{{"type":"NewCallParticipant","space_id":"{S}","room_id":"{R}","endpoint_id":"e"}}"#),
        ),
        (
            AppEvent::CallParticipantLeft { space_id: SPACE, room_id: ROOM, endpoint_id: "e".into() },
            format!(r#"{{"type":"CallParticipantLeft","space_id":"{S}","room_id":"{R}","endpoint_id":"e"}}"#),
        ),
        (
            AppEvent::SpaceAdded { space_id: SPACE, space_name: "Test".into(), admin: Some("adm".into()), device: None },
            format!(r#"{{"type":"SpaceAdded","space_id":"{S}","space_name":"Test","admin":"adm","device":null}}"#),
        ),
        (AppEvent::JoinRequestsChanged { space_id: SPACE }, format!(r#"{{"type":"JoinRequestsChanged","space_id":"{S}"}}"#)),
        (AppEvent::SpaceRemoved { space_id: SPACE }, format!(r#"{{"type":"SpaceRemoved","space_id":"{S}"}}"#)),
        (
            AppEvent::RelayActivity { space_id: SPACE, room_id: ROOM, author_id: "a".into() },
            format!(r#"{{"type":"RelayActivity","space_id":"{S}","room_id":"{R}","author_id":"a"}}"#),
        ),
        (
            AppEvent::CallStateChanged { call: Some(CallState { space_id: SPACE, room_id: ROOM, muted: true }) },
            format!(r#"{{"type":"CallStateChanged","call":{{"space_id":"{S}","room_id":"{R}","muted":true}}}}"#),
        ),
        (AppEvent::CallStateChanged { call: None }, r#"{"type":"CallStateChanged","call":null}"#.to_string()),
        (
            AppEvent::ArchiveChanged { space_id: SPACE, room_id: ROOM, archive: archive(ArchiveStatus::Locked) },
            format!(r#"{{"type":"ArchiveChanged","space_id":"{S}","room_id":"{R}","archive":{{"status":{{"state":"locked"}},"k":2,"shareholders":["a","b"],"available":1,"reopenable":false,"fingerprint":"abcd efgh"}}}}"#),
        ),
        (AppEvent::UnlockRequestsChanged { space_id: SPACE }, format!(r#"{{"type":"UnlockRequestsChanged","space_id":"{S}"}}"#)),
        (
            AppEvent::RoomRemoved { space_id: SPACE, room_id: ROOM },
            format!(r#"{{"type":"RoomRemoved","space_id":"{S}","room_id":"{R}"}}"#),
        ),
        (AppEvent::ArchiveRoomsChanged { space_id: SPACE }, format!(r#"{{"type":"ArchiveRoomsChanged","space_id":"{S}"}}"#)),
    ];
    for (event, expected) in cases {
        assert_eq!(json(&event), expected);
    }
}

#[test]
fn archive_states_are_tagged_snake_case_and_unlocking_carries_its_counts() {
    let states = [
        (ArchiveStatus::SettingUp, r#"{"state":"setting_up"}"#),
        (ArchiveStatus::Failed, r#"{"state":"failed"}"#),
        (ArchiveStatus::Locked, r#"{"state":"locked"}"#),
        (ArchiveStatus::Unlocking { approvals: 1, needed: 3 }, r#"{"state":"unlocking","approvals":1,"needed":3}"#),
        (ArchiveStatus::Unlocked, r#"{"state":"unlocked"}"#),
    ];
    for (status, expected) in states {
        assert_eq!(json(&status), expected);
    }
    let mut view = archive(ArchiveStatus::SettingUp);
    view.fingerprint = None;
    assert_eq!(
        json(&view),
        r#"{"status":{"state":"setting_up"},"k":2,"shareholders":["a","b"],"available":1,"reopenable":false,"fingerprint":null}"#
    );
}

#[test]
fn connection_kinds_are_lowercase() {
    assert_eq!(json(&ConnectionKind::Direct), r#""direct""#);
    assert_eq!(json(&ConnectionKind::Relayed), r#""relayed""#);
    assert_eq!(json(&ConnectionKind::Unknown), r#""unknown""#);
}

#[test]
fn message_contents_are_externally_tagged_with_the_fields_the_apps_read() {
    let image = MessageContent::Image {
        filename: "a.png".into(),
        mime: "image/png".into(),
        thumbnail_base64: "AAAA".into(),
        media_key: "media/1#ff".into(),
    };
    assert_eq!(
        json(&image),
        r#"{"Image":{"filename":"a.png","mime":"image/png","thumbnail_base64":"AAAA","media_key":"media/1#ff"}}"#
    );
    let file = MessageContent::File { filename: "a.pdf".into(), mime: "application/pdf".into(), size: 42, media_key: "media/2".into() };
    assert_eq!(json(&file), r#"{"File":{"filename":"a.pdf","mime":"application/pdf","size":42,"media_key":"media/2"}}"#);
}

#[test]
fn sound_effects_and_their_settings_use_kebab_case_names() {
    use crate::sound_effects::{SoundEffect, SoundEffectSetting};
    let names = [
        (SoundEffect::MessageSend, "message-send"),
        (SoundEffect::MessageReceive, "message-receive"),
        (SoundEffect::CallJoin, "call-join"),
        (SoundEffect::CallLeave, "call-leave"),
        (SoundEffect::Mute, "mute"),
        (SoundEffect::Unmute, "unmute"),
        (SoundEffect::Click, "click"),
        (SoundEffect::Test, "test"),
    ];
    for (effect, name) in names {
        assert_eq!(json(&effect), format!("{name:?}"));
        assert_eq!(effect.name(), name);
    }
    let setting = SoundEffectSetting { effect: SoundEffect::CallJoin, enabled: false };
    assert_eq!(json(&setting), r#"{"effect":"call-join","enabled":false}"#);
}
