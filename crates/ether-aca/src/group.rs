use crate::AcaError;

/// A sandbox group: its subscription, resource group and name, from the
/// full ARM resource ID
/// (`/subscriptions/{sub}/resourceGroups/{rg}/providers/Microsoft.App/sandboxGroups/{name}`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupId {
    pub subscription: String,
    pub resource_group: String,
    pub name: String,
}

impl GroupId {
    /// Parses the ARM resource ID of a group. Letter case of the fixed
    /// segments does not matter (ARM IDs come in either case).
    pub fn parse(id: &str) -> Result<Self, AcaError> {
        let bad = || {
            AcaError::Invalid(
                "the sandbox group must be a resource ID: /subscriptions/<sub>/resourceGroups/<rg>/providers/Microsoft.App/sandboxGroups/<name>"
                    .into(),
            )
        };
        let parts: Vec<&str> = id.trim().trim_matches('/').split('/').collect();
        let [s, sub, r, rg, p, ns, t, name] = parts.as_slice() else {
            return Err(bad());
        };
        let fixed = [
            (s, "subscriptions"),
            (r, "resourceGroups"),
            (p, "providers"),
            (ns, "Microsoft.App"),
            (t, "sandboxGroups"),
        ];
        if fixed.iter().any(|(a, b)| !a.eq_ignore_ascii_case(b)) {
            return Err(bad());
        }
        for v in [sub, rg, name] {
            if !segment_ok(v) {
                return Err(bad());
            }
        }
        Ok(GroupId {
            subscription: sub.to_string(),
            resource_group: rg.to_string(),
            name: name.to_string(),
        })
    }

    /// The data-plane path of the group (no `providers` segment).
    pub fn data_path(&self) -> String {
        format!(
            "/subscriptions/{}/resourceGroups/{}/sandboxGroups/{}",
            self.subscription, self.resource_group, self.name
        )
    }
}

/// A path segment that needs no escaping: ARM names of subscriptions,
/// resource groups and sandbox groups use letters, digits and `-_.()`.
fn segment_ok(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '(' | ')'))
}

/// A sandbox ID as a path segment: the service makes them, but a caller
/// may pass one from storage, so anything that could change the path is
/// refused.
pub(crate) fn sandbox_segment(id: &str) -> Result<&str, AcaError> {
    if segment_ok(id) {
        Ok(id)
    } else {
        Err(AcaError::Invalid(
            "a sandbox ID has only letters, digits and -_.()".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_an_arm_id_into_the_data_plane_path() {
        let g = GroupId::parse(
            "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/rg-1/providers/Microsoft.App/sandboxGroups/runs",
        )
        .unwrap();
        assert_eq!(
            g.data_path(),
            "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/rg-1/sandboxGroups/runs"
        );
        let g = GroupId::parse(
            "/SUBSCRIPTIONS/s/resourcegroups/r/providers/microsoft.app/sandboxgroups/n/",
        )
        .unwrap();
        assert_eq!(g.name, "n");
    }

    #[test]
    fn refuses_other_ids_and_unsafe_segments() {
        for bad in [
            "",
            "/subscriptions/s/resourceGroups/r",
            "/subscriptions/s/resourceGroups/r/providers/Microsoft.App/containerApps/n",
            "/subscriptions/s/resourceGroups/r/providers/Microsoft.App/sandboxGroups/n/sandboxes/x",
            "/subscriptions/s/resourceGroups/../providers/Microsoft.App/sandboxGroups/n",
            "/subscriptions/s/resourceGroups/r?x=1/providers/Microsoft.App/sandboxGroups/n",
        ] {
            assert!(GroupId::parse(bad).is_err(), "{bad}");
        }
        assert!(sandbox_segment("sb-1").is_ok());
        assert!(sandbox_segment("a/b").is_err());
        assert!(sandbox_segment("..").is_err());
        assert!(sandbox_segment("a?b").is_err());
    }
}
