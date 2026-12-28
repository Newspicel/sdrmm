use axum::{extract::MatchedPath, http::Method};
use sdrmm_wire::{ClientCommand, UserRole};

/// Routes that grant access or hold credentials.
const ADMIN_ROUTES: &[(Method, &str)] = &[
    (Method::GET, "/api/phones"),
    (Method::PATCH, "/api/phones/{id}"),
    (Method::DELETE, "/api/phones/{id}"),
    (Method::PUT, "/api/phones/access"),
    (Method::POST, "/api/phones/offers"),
    (Method::DELETE, "/api/phones/offers"),
    (Method::GET, "/api/accounts"),
    (Method::POST, "/api/accounts"),
    (Method::PUT, "/api/accounts/{id}"),
    (Method::DELETE, "/api/accounts/{id}"),
    (Method::POST, "/api/accounts/{id}/sign-in"),
    (Method::GET, "/api/accounts/{id}/sign-in"),
    (Method::GET, "/api/diagnostics"),
];

/// Routes that work out an answer from what they are sent and change nothing.
const VIEWER_ROUTES: &[(Method, &str)] = &[(Method::POST, "/api/channeltypes/band")];

fn listed(routes: &[(Method, &str)], method: &Method, route: Option<&str>) -> bool {
    route.is_some_and(|path| {
        routes
            .iter()
            .any(|(allowed, listed)| allowed == method && *listed == path)
    })
}

/// The least role a request needs: reading is open to viewers, changing anything takes an
/// operator, and access and credentials take an admin.
pub(crate) fn needed(method: &Method, matched: Option<&MatchedPath>) -> UserRole {
    route_needs(method, matched.map(MatchedPath::as_str))
}

pub(super) fn route_needs(method: &Method, route: Option<&str>) -> UserRole {
    let reads = *method == Method::GET || *method == Method::HEAD;
    if listed(ADMIN_ROUTES, method, route) {
        UserRole::Admin
    } else if reads || listed(VIEWER_ROUTES, method, route) {
        UserRole::Viewer
    } else {
        UserRole::Operator
    }
}

/// The least role a socket command needs. Speaking keys a transmitter.
pub(crate) const fn command_needs(command: &ClientCommand) -> UserRole {
    match command {
        ClientCommand::Speak { .. } => UserRole::Operator,
        ClientCommand::SubscribeDiagnostics { .. }
        | ClientCommand::SubscribeSurface { .. }
        | ClientCommand::UnsubscribeSurface { .. }
        | ClientCommand::SubscribePort { .. }
        | ClientCommand::UnsubscribePort { .. }
        | ClientCommand::SubscribeSink { .. }
        | ClientCommand::UnsubscribeSink { .. }
        | ClientCommand::PublishPose { .. }
        | ClientCommand::SyncClock { .. }
        | ClientCommand::Present { .. }
        | ClientCommand::Point(_)
        | ClientCommand::DrawnFaces { .. } => UserRole::Viewer,
    }
}

pub(crate) const fn refusal_text(needed: UserRole) -> &'static str {
    match needed {
        UserRole::Viewer => "Needs the viewer role",
        UserRole::Operator => "Needs the operator role",
        UserRole::Admin => "Needs the admin role",
    }
}
