//! Who a client is and what it can ask for.

use std::fmt;

use overclock_protocol::client::{Authenticate, Operation};
use overclock_protocol::ids::{GrantId, Secret};

/// The identity of a connection. It comes from the credential and never changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Caller {
    /// The desktop or the CLI of the local user.
    Management,
    /// An agent that has a grant.
    Grant(GrantId),
}

impl Caller {
    /// Tells whether this caller can use the operation at all.
    ///
    /// The `match` names every operation. A new one does not compile before somebody decides who can
    /// use it. The scope of a grant is a separate check in each operation.
    pub(super) fn permits(&self, operation: &Operation) -> bool {
        match operation {
            // A connection uses these before it has a caller.
            Operation::Hello(_) | Operation::Authenticate(_) => false,
            Operation::Subscribe(_) | Operation::Unsubscribe(_) | Operation::Cancel(_) => true,
        }
    }
}

// The text is for the log. A grant ID is not a secret.
impl fmt::Display for Caller {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Management => formatter.write_str("management"),
            Self::Grant(grant) => write!(formatter, "grant {grant}"),
        }
    }
}

/// The source of the credentials of grants.
// `Send + Sync` lets connections on different threads share one value.
pub(super) trait Grants: Send + Sync {
    /// Tells whether `secret` belongs to the active grant `grant`.
    ///
    /// The answer for an unknown grant is `false`, as for a wrong secret.
    fn verify(&self, grant: &GrantId, secret: &Secret) -> bool;
}

/// The source for an engine without grants.
pub(super) struct NoGrants;

impl Grants for NoGrants {
    fn verify(&self, _grant: &GrantId, _secret: &Secret) -> bool {
        false
    }
}

/// Every credential that the engine accepts.
pub(super) struct Credentials {
    /// The secret of the local user.
    pub(super) management: Secret,
    /// The credentials of agents. `dyn` hides which type is behind the trait.
    pub(super) grants: Box<dyn Grants>,
}

impl Credentials {
    /// Returns the caller that the credential belongs to, or `None` for every refusal.
    pub(super) fn verify(&self, credential: &Authenticate) -> Option<Caller> {
        match &credential.grant_id {
            // `==` on secrets takes the same time for each wrong value.
            None => (credential.secret == self.management).then_some(Caller::Management),
            Some(grant) => self
                .grants
                .verify(grant, &credential.secret)
                .then(|| Caller::Grant(grant.clone())),
        }
    }
}
