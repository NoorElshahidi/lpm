//! UID to user name, from `/etc/passwd`.
//!
//! Limitation: only /etc/passwd is read, so users that come from LDAP or
//! another NSS source show up as numbers. `getpwuid_r` would cover them.

use std::collections::HashMap;

#[derive(Debug, Clone, Default)]
pub struct Users {
    names: HashMap<u32, String>,
}

impl Users {
    pub fn system() -> Users {
        Users::from_passwd(&std::fs::read_to_string("/etc/passwd").unwrap_or_default())
    }

    pub fn from_passwd(passwd: &str) -> Users {
        let names = passwd
            .lines()
            .filter_map(|line| {
                let mut fields = line.split(':');
                let name = fields.next()?;
                let uid = fields.nth(1)?.parse().ok()?;
                Some((uid, name.to_string()))
            })
            .collect();
        Users { names }
    }

    /// The user name, or the number itself if the UID has no entry.
    pub fn name(&self, uid: u32) -> String {
        self.names.get(&uid).cloned().unwrap_or_else(|| uid.to_string())
    }

    pub fn uid(&self, name: &str) -> Option<u32> {
        self.names.iter().find(|(_, n)| *n == name).map(|(uid, _)| *uid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_names_both_ways_and_falls_back_to_number() {
        let users = Users::from_passwd(
            "root:x:0:0:root:/root:/bin/bash\n# comment\nbroken\nalice:x:1000:1000::/home/alice:/bin/sh\n",
        );
        assert_eq!(users.name(0), "root");
        assert_eq!(users.name(1000), "alice");
        assert_eq!(users.name(4242), "4242");
        assert_eq!(users.uid("alice"), Some(1000));
        assert_eq!(users.uid("nobody-here"), None);
    }
}
