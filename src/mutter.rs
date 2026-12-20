use std::collections::HashMap;
use std::time::Duration;

use anyhow::{Context, Result};
use futures_util::StreamExt;
use zbus::{OwnedObjectPath, Variant as Value};

const RD: &str = "org.gnome.Mutter.RemoteDesktop";
const SC: &str = "org.gnome.Mutter.ScreenCast";

/// Remote desktop and screen cast sessions talking to Mutter directly, without the portal.
pub struct Mutter {
    rd: zbus::Proxy<'static>,
    stream_path: String,
    pub node_id: u32,
}

impl Mutter {
    pub async fn start(conn: &zbus::Connection, connector: &str) -> Result<Self> {
        let root = zbus::Proxy::new(conn, RD, "/org/gnome/Mutter/RemoteDesktop", RD).await?;
        let rd_path: OwnedObjectPath = root
            .call("CreateSession", &())
            .await
            .context("CreateSession")?;
        let rd = zbus::Proxy::new_owned(conn.clone(), RD, rd_path, format!("{RD}.Session")).await?;
        let session_id: String = rd.get_property("SessionId").await?;

        let sc_root = zbus::Proxy::new(conn, SC, "/org/gnome/Mutter/ScreenCast", SC).await?;
        let props: HashMap<&str, Value> = HashMap::from([(
            "remote-desktop-session-id",
            Value::from(session_id.as_str()),
        )]);
        let sc_path: OwnedObjectPath = sc_root
            .call("CreateSession", &(props,))
            .await
            .context("ScreenCast CreateSession")?;
        let sc = zbus::Proxy::new_owned(conn.clone(), SC, sc_path, format!("{SC}.Session")).await?;

        // 1 = cursor drawn into the frames, so the model sees where the pointer is.
        let rec: HashMap<&str, Value> = HashMap::from([("cursor-mode", Value::U32(1))]);
        let stream_path: OwnedObjectPath = sc
            .call("RecordMonitor", &(connector, rec))
            .await
            .context("RecordMonitor")?;
        let stream = zbus::Proxy::new_owned(
            conn.clone(),
            SC,
            stream_path.clone(),
            format!("{SC}.Stream"),
        )
        .await?;
        let mut added = stream.receive_signal("PipeWireStreamAdded").await?;

        rd.call_method("Start", &()).await.context("Start")?;
        let msg = tokio::time::timeout(Duration::from_secs(10), added.next())
            .await
            .context("no PipeWire stream")?
            .context("signal stream ended")?;
        let node_id: u32 = msg.body().deserialize()?;
        Ok(Mutter {
            rd,
            stream_path: stream_path.to_string(),
            node_id,
        })
    }

    pub async fn motion(&self, x: f64, y: f64) -> Result<()> {
        self.rd
            .call_method(
                "NotifyPointerMotionAbsolute",
                &(self.stream_path.as_str(), x, y),
            )
            .await?;
        Ok(())
    }

    pub async fn button(&self, button: i32, pressed: bool) -> Result<()> {
        self.rd
            .call_method("NotifyPointerButton", &(button, pressed))
            .await?;
        Ok(())
    }

    pub async fn axis_discrete(&self, horizontal: bool, steps: i32) -> Result<()> {
        self.rd
            .call_method("NotifyPointerAxisDiscrete", &(horizontal as u32, steps))
            .await?;
        Ok(())
    }

    pub async fn keysym(&self, sym: u32, pressed: bool) -> Result<()> {
        self.rd
            .call_method("NotifyKeyboardKeysym", &(sym, pressed))
            .await?;
        Ok(())
    }
}
