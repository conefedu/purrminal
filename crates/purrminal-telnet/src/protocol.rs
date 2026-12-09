//! Telnet byte-level protocol: constants, an incremental parser, encoders.

pub const IAC: u8 = 255;
pub const DONT: u8 = 254;
pub const DO: u8 = 253;
pub const WONT: u8 = 252;
pub const WILL: u8 = 251;
pub const SB: u8 = 250;
pub const SE: u8 = 240;

pub const ECHO: u8 = 1;
pub const SGA: u8 = 3;
pub const TTYPE: u8 = 24;
pub const NAWS: u8 = 31;
pub const TTYPE_IS: u8 = 0;
pub const TTYPE_SEND: u8 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Data(Vec<u8>),
    Will(u8),
    Wont(u8),
    Do(u8),
    Dont(u8),
    /// `IAC SB opt ... IAC SE` with IAC IAC unescaped.
    Subnegotiation(u8, Vec<u8>),
    /// Other 2-byte commands (NOP, GA, AYT, …).
    Command(u8),
}

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
enum St {
    #[default]
    Data,
    Iac,
    Opt(u8),
    SbOpt,
    Sb,
    SbIac,
}

/// Incremental parser; sequences split across reads are handled.
#[derive(Default)]
pub struct Parser {
    st: St,
    sb_opt: u8,
    sb: Vec<u8>,
}

impl Parser {
    pub fn feed(&mut self, input: &[u8]) -> Vec<Event> {
        // Most terminal output has no Telnet framing at all. Only skip the
        // state machine at a data boundary: a plain byte after a split IAC,
        // for example, is a command, not application data.
        if input.is_empty() {
            return Vec::new();
        }
        if self.st == St::Data && !input.contains(&IAC) {
            return vec![Event::Data(input.to_vec())];
        }
        self.feed_bytes(input)
    }

    fn feed_bytes(&mut self, input: &[u8]) -> Vec<Event> {
        let mut out = vec![];
        let mut data = vec![];
        let flush = |data: &mut Vec<u8>, out: &mut Vec<Event>| {
            if !data.is_empty() {
                out.push(Event::Data(std::mem::take(data)));
            }
        };
        for &b in input {
            self.st = match self.st {
                St::Data if b == IAC => St::Iac,
                St::Data => {
                    data.push(b);
                    St::Data
                }
                St::Iac => match b {
                    IAC => {
                        data.push(IAC);
                        St::Data
                    }
                    WILL | WONT | DO | DONT => St::Opt(b),
                    SB => St::SbOpt,
                    _ => {
                        flush(&mut data, &mut out);
                        out.push(Event::Command(b));
                        St::Data
                    }
                },
                St::Opt(verb) => {
                    flush(&mut data, &mut out);
                    out.push(match verb {
                        WILL => Event::Will(b),
                        WONT => Event::Wont(b),
                        DO => Event::Do(b),
                        _ => Event::Dont(b),
                    });
                    St::Data
                }
                St::SbOpt => {
                    self.sb_opt = b;
                    self.sb.clear();
                    St::Sb
                }
                St::Sb if b == IAC => St::SbIac,
                St::Sb => {
                    self.sb.push(b);
                    St::Sb
                }
                St::SbIac => match b {
                    SE => {
                        flush(&mut data, &mut out);
                        out.push(Event::Subnegotiation(
                            self.sb_opt,
                            std::mem::take(&mut self.sb),
                        ));
                        St::Data
                    }
                    IAC => {
                        self.sb.push(IAC);
                        St::Sb
                    }
                    _ => St::Sb, // malformed; keep collecting
                },
            };
        }
        flush(&mut data, &mut out);
        out
    }
}

pub fn cmd(verb: u8, opt: u8) -> [u8; 3] {
    [IAC, verb, opt]
}

/// `IAC SB NAWS w w h h IAC SE`, doubling any 255 byte.
pub fn naws_bytes(cols: u16, rows: u16) -> Vec<u8> {
    let mut v = vec![IAC, SB, NAWS];
    for b in [cols.to_be_bytes(), rows.to_be_bytes()].concat() {
        v.push(b);
        if b == IAC {
            v.push(IAC);
        }
    }
    v.extend_from_slice(&[IAC, SE]);
    v
}

pub fn escape_iac(data: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(data.len());
    for &b in data {
        v.push(b);
        if b == IAC {
            v.push(IAC);
        }
    }
    v
}

#[cfg(test)]
mod perf_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mixed_stream_split_anywhere() {
        let stream: Vec<u8> = [
            b"hi".as_slice(),
            &[IAC, DO, NAWS],
            b"a",
            &[IAC, IAC],
            &[IAC, SB, TTYPE, TTYPE_SEND, IAC, SE],
            &[IAC, SB, 99, 1, IAC, IAC, 2, IAC, SE],
            &[IAC, 241],
            b"z",
        ]
        .concat();
        let expected = vec![
            Event::Data(b"hi".to_vec()),
            Event::Do(NAWS),
            Event::Data(vec![b'a', IAC]),
            Event::Subnegotiation(TTYPE, vec![TTYPE_SEND]),
            Event::Subnegotiation(99, vec![1, IAC, 2]),
            Event::Command(241),
            Event::Data(b"z".to_vec()),
        ];
        // Whole, and split at every position.
        assert_eq!(Parser::default().feed(&stream), expected);
        for cut in 0..stream.len() {
            let mut p = Parser::default();
            let mut ev = p.feed(&stream[..cut]);
            ev.extend(p.feed(&stream[cut..]));
            // Adjacent Data events may be split; merge them before comparing.
            let mut merged: Vec<Event> = vec![];
            for e in ev {
                match (merged.last_mut(), e) {
                    (Some(Event::Data(a)), Event::Data(b)) => a.extend(b),
                    (_, e) => merged.push(e),
                }
            }
            assert_eq!(merged, expected, "cut at {cut}");
        }
    }

    #[test]
    fn encoders() {
        assert_eq!(
            naws_bytes(80, 24),
            vec![IAC, SB, NAWS, 0, 80, 0, 24, IAC, SE]
        );
        assert_eq!(
            naws_bytes(255, 1),
            vec![IAC, SB, NAWS, 0, 255, 255, 0, 1, IAC, SE]
        );
        assert_eq!(escape_iac(&[1, 255, 2]), vec![1, 255, 255, 2]);
    }
}
