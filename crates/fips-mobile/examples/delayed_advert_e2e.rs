//! Deterministic local FIPS mobile-session connectivity check.

use std::{env, error::Error, time::Duration};

use fips_mobile::{
    FipsMobileQuicSession, FipsMobileQuicSessionConfig, FipsMobileQuicSessionStatus, Identity,
};
use tokio::sync::oneshot;
use tokio::time::{sleep, timeout};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

const CALLER_STREAM: &[u8] = b"caller persistent stream";
const RESPONDER_STREAM: &[u8] = b"responder persistent stream";
const CALLER_DATAGRAM: &[u8] = b"caller datagram";
const RESPONDER_DATAGRAM: &[u8] = b"responder datagram";

struct Args {
    relay: String,
    stun: String,
    app: String,
    advert_delay: Duration,
    timeout: Duration,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            std::env::var("RUST_LOG")
                .unwrap_or_else(|_| "warn,fips::discovery::nostr=info".to_string()),
        )
        .with_target(false)
        .try_init()
        .ok();
    let args = Args::parse()?;
    run(args).await
}

async fn run(args: Args) -> Result<()> {
    let caller_identity = Identity::generate();
    let responder_identity = Identity::generate();
    let responder_npub = responder_identity.npub();
    let (started_tx, started_rx) = oneshot::channel();
    let caller_config = session_config(&args);
    let mut responder = FipsMobileQuicSession::new(responder_identity, session_config(&args));

    let caller_task = tokio::spawn(async move {
        let mut caller = FipsMobileQuicSession::new(caller_identity, caller_config);
        let _ = started_tx.send(());
        caller.connect(responder_npub).await?;
        Ok::<_, fips_mobile::FipsMobileQuicSessionError>(caller)
    });

    timeout(args.timeout, started_rx)
        .await
        .map_err(|_| timed_out("caller did not begin connect"))??;
    sleep(args.advert_delay).await;
    timeout(args.timeout, responder.start_accept())
        .await
        .map_err(|_| timed_out("responder start_accept"))??;
    timeout(args.timeout, responder.accept())
        .await
        .map_err(|_| timed_out("responder accept"))??;
    let mut caller = timeout(args.timeout, caller_task)
        .await
        .map_err(|_| timed_out("caller connect"))???;

    require_connected(&caller, "caller")?;
    require_connected(&responder, "responder")?;
    caller.max_datagram_size()?;
    responder.max_datagram_size()?;

    timeout(args.timeout, caller.send(CALLER_STREAM))
        .await
        .map_err(|_| timed_out("caller stream send"))??;
    if timeout(args.timeout, responder.receive())
        .await
        .map_err(|_| timed_out("responder stream receive"))??
        != CALLER_STREAM
    {
        return Err("responder received an unexpected persistent-stream frame".into());
    }
    timeout(args.timeout, responder.send(RESPONDER_STREAM))
        .await
        .map_err(|_| timed_out("responder stream send"))??;
    if timeout(args.timeout, caller.receive())
        .await
        .map_err(|_| timed_out("caller stream receive"))??
        != RESPONDER_STREAM
    {
        return Err("caller received an unexpected persistent-stream frame".into());
    }

    caller.send_datagram(CALLER_DATAGRAM)?;
    responder.send_datagram(RESPONDER_DATAGRAM)?;
    if timeout(args.timeout, responder.receive_datagram())
        .await
        .map_err(|_| timed_out("responder datagram receive"))??
        != CALLER_DATAGRAM
    {
        return Err("responder received an unexpected datagram".into());
    }
    if timeout(args.timeout, caller.receive_datagram())
        .await
        .map_err(|_| timed_out("caller datagram receive"))??
        != RESPONDER_DATAGRAM
    {
        return Err("caller received an unexpected datagram".into());
    }

    caller.stop().await?;
    responder.stop().await?;
    println!(
        "PASS delayed-advert FIPS Nostr discovery, persistent QUIC stream, and bidirectional datagrams"
    );
    Ok(())
}

fn session_config(args: &Args) -> FipsMobileQuicSessionConfig {
    let mut config = FipsMobileQuicSessionConfig::default();
    config.discovery.advert_relays = vec![args.relay.clone()];
    config.discovery.dm_relays = vec![args.relay.clone()];
    config.discovery.stun_servers = vec![args.stun.clone()];
    config.discovery.share_local_candidates = true;
    config.discovery.app = args.app.clone();
    config.discovery.signal_ttl_secs = args.timeout.as_secs().max(1);
    config.quic.timeout = args.timeout;
    config
}

fn require_connected(session: &FipsMobileQuicSession, role: &str) -> Result<()> {
    if session.status() != FipsMobileQuicSessionStatus::Connected {
        return Err(format!("{role} did not establish a persistent QUIC session").into());
    }
    Ok(())
}

fn timed_out(operation: &str) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        format!("timed out: {operation}"),
    )
}

impl Args {
    fn parse() -> Result<Self> {
        let mut values = env::args().skip(1);
        let mut relay = None;
        let mut stun = None;
        let mut app = format!("fips-mobile-delayed-advert-{}", std::process::id());
        let mut advert_delay = Duration::from_millis(1_000);
        let mut timeout = Duration::from_secs(15);

        while let Some(flag) = values.next() {
            match flag.as_str() {
                "--relay" => relay = Some(required_value(&mut values, &flag)?),
                "--stun" => stun = Some(required_value(&mut values, &flag)?),
                "--app" => app = required_value(&mut values, &flag)?,
                "--advert-delay-ms" => {
                    advert_delay =
                        Duration::from_millis(required_value(&mut values, &flag)?.parse()?)
                }
                "--timeout-seconds" => {
                    timeout = Duration::from_secs(required_value(&mut values, &flag)?.parse()?)
                }
                "--help" | "-h" => {
                    println!(
                        "Usage: delayed_advert_e2e --relay ws://127.0.0.1:PORT --stun stun:127.0.0.1:PORT [--app NAME] [--advert-delay-ms 1000] [--timeout-seconds 15]"
                    );
                    std::process::exit(0);
                }
                _ => return Err(format!("unknown argument `{flag}`").into()),
            }
        }
        let relay = relay.ok_or("--relay is required")?;
        let stun = stun.ok_or("--stun is required")?;
        if timeout.is_zero() {
            return Err("--timeout-seconds must be greater than zero".into());
        }
        Ok(Self {
            relay,
            stun,
            app,
            advert_delay,
            timeout,
        })
    }
}

fn required_value(values: &mut impl Iterator<Item = String>, flag: &str) -> Result<String> {
    values
        .next()
        .ok_or_else(|| format!("{flag} requires a value").into())
}
