//! The commands that sign a person in and out on this computer.

use std::path::PathBuf;

use crate::client::{Api, ClientError, ClientFile, Login, Target, access_from_env, host_name};

type Res<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The logins of this OS user.
pub fn client_file() -> Res<ClientFile> {
    Ok(ClientFile::load(&client_path()?)?)
}

fn client_path() -> Res<PathBuf> {
    ClientFile::default_path()
        .ok_or_else(|| "no folder for the login file: set APPDATA (Windows) or HOME".into())
}

/// The client of a login, with the Cloudflare Access token of the
/// environment.
pub fn api_of(login: &Login) -> Res<Api> {
    Ok(Api::of(login, &host_name())?.with_access(access_from_env()))
}

/// `ether login`: signs this computer in, once a browser approves it.
pub async fn login(url: &str) -> Res {
    let api = Api::new(url, &host_name(), None)?.with_access(access_from_env());
    let p = api.start_pairing().await?;
    let mins = p.start.expires.saturating_sub(ether_data::util::now_ms()) / 60_000;
    println!("Sign in to {url} as {}.", p.start.label);
    println!("Approve it in a browser where you are signed in to Ether:");
    println!("  open {}", p.link(url));
    println!("  or answer the prompt \"A new device wants to sign in as you\".");
    println!(
        "Code: {} (check that the browser shows the same code)",
        p.start.code
    );
    println!(
        "The request expires in about {} min. Waiting... (Ctrl+C stops)",
        mins.max(1)
    );
    let login = tokio::select! {
        r = p.wait(&api) => r?,
        _ = tokio::signal::ctrl_c() => {
            let _ = p.cancel(&api).await;
            return Err("stopped: the sign-in request is cancelled".into());
        }
    };
    let path = client_path()?;
    let mut file = ClientFile::load(&path)?;
    file.put(login.clone());
    file.save(&path)?;
    println!(
        "Signed in as {}{} to {}.",
        login.person,
        if login.owner { " (owner)" } else { "" },
        login.url
    );
    println!(
        "This computer is \"{}\" in Your devices; sign it out there or with `ether logout`.",
        login.label
    );
    Ok(())
}

/// `ether logout`.
pub async fn logout(url: Option<&str>) -> Res {
    let path = client_path()?;
    let mut file = ClientFile::load(&path)?;
    let Some(login) = file.remove(url) else {
        return Err(match url {
            Some(u) => format!("not signed in to {}", ether_data::util::normalize_url(u)).into(),
            None => "not signed in".into(),
        });
    };
    // The login goes from this computer in any case; the node ends the
    // session when it can be reached.
    file.save(&path)?;
    match api_of(&login)?.sign_out().await {
        Ok(()) | Err(ClientError::SignedOut(_)) => {
            println!("Signed out of {}.", login.url);
            Ok(())
        }
        Err(e) => Err(format!(
            "the login is gone from this computer, but {} did not end the session ({e}): sign \"{}\" out in Your devices",
            login.url, login.label
        )
        .into()),
    }
}

/// `ether whoami`.
pub async fn whoami(way: Result<Target, ClientError>) -> Res {
    match way? {
        Target::Http(login) => {
            let me = api_of(&login)?.me().await?;
            println!(
                "{}{} at {} ({})",
                me.person.name,
                if me.person.owner { " (owner)" } else { "" },
                login.url,
                me.deployment.name
            );
            println!("device: {}", login.label);
        }
        Target::Local(dir) => {
            println!(
                "not signed in; client commands use the node in {} with its local token",
                dir.display()
            );
        }
    }
    Ok(())
}
