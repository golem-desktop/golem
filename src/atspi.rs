use std::time::Duration;

use anyhow::{Context, Result, bail};
use futures_util::future::join_all;
use serde::Serialize;
use zbus::OwnedObjectPath;

const ACC: &str = "org.a11y.atspi.Accessible";
const ROOT: &str = "/org/a11y/atspi/accessible/root";
const REGISTRY: &str = "org.a11y.atspi.Registry";

const ACTIVE: u32 = 1;
const CHECKED: u32 = 4;
const EDITABLE: u32 = 7;
const ENABLED: u32 = 8;
const EXPANDED: u32 = 10;
const FOCUSED: u32 = 12;
const PRESSED: u32 = 20;
const SELECTED: u32 = 23;
const SENSITIVE: u32 = 24;
const SHOWING: u32 = 25;
const VISIBLE: u32 = 30;

const MAX_NODES: usize = 4000;

#[derive(Clone, Debug, PartialEq)]
pub struct NodeRef {
    pub bus: String,
    pub path: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Element {
    #[serde(skip)]
    pub node: NodeRef,
    pub id: usize,
    pub depth: usize,
    pub role: String,
    pub name: String,
    pub states: Vec<&'static str>,
    pub actions: Vec<String>,
    pub editable: bool,
    pub value: Option<String>,
    /// Inside a showing web document, as opposed to the browser's own toolbar, tabs and title.
    #[serde(skip)]
    pub in_page: bool,
}

pub struct Atspi {
    conn: zbus::Connection,
    /// On the user's own desktop, another app than the active one would be the wrong one.
    active_only: bool,
}

impl Atspi {
    /// Connects to the accessibility bus that belongs to the session bus `session`.
    pub async fn connect(session: &zbus::Connection, active_only: bool) -> Result<Self> {
        let launcher =
            zbus::Proxy::new(session, "org.a11y.Bus", "/org/a11y/bus", "org.a11y.Bus").await?;
        let addr: String = launcher
            .call("GetAddress", &())
            .await
            .context("org.a11y.Bus.GetAddress")?;
        let conn = zbus::connection::Builder::address(addr.as_str())
            .build()
            .await?;
        Ok(Atspi { conn, active_only })
    }

    async fn proxy(&self, n: &NodeRef, iface: &'static str) -> Result<zbus::Proxy<'static>> {
        Ok(
            zbus::proxy::Builder::<zbus::Proxy<'static>>::new(&self.conn)
                .destination(n.bus.clone())
                .path(n.path.clone())
                .interface(iface)
                .cache_properties(zbus::proxy::CacheProperties::No)
                .build()
                .await?,
        )
    }

    async fn children(&self, n: &NodeRef) -> Result<Vec<NodeRef>> {
        let p = self.proxy(n, ACC).await?;
        let kids: Vec<(String, OwnedObjectPath)> = p.call("GetChildren", &()).await?;
        Ok(kids
            .into_iter()
            .filter(|(_, path)| path.as_str() != "/org/a11y/atspi/null")
            .map(|(bus, path)| NodeRef {
                bus,
                path: path.to_string(),
            })
            .collect())
    }

    async fn states(&self, n: &NodeRef) -> Result<Vec<u32>> {
        let p = self.proxy(n, ACC).await?;
        Ok(p.call("GetState", &()).await?)
    }

    async fn name_role(&self, n: &NodeRef) -> Result<(String, String)> {
        let p = self.proxy(n, ACC).await?;
        let name: String = p.get_property("Name").await.unwrap_or_default();
        let role: String = p.call("GetRoleName", &()).await?;
        Ok((name, role))
    }

    /// Applications with a window on screen: (application node, its name, has the active window).
    pub async fn apps(&self) -> Result<Vec<(NodeRef, String, bool)>> {
        let root = NodeRef {
            bus: REGISTRY.into(),
            path: ROOT.into(),
        };
        let mut out = Vec::new();
        for app in self.children(&root).await? {
            let Ok((name, _)) = self.name_role(&app).await else {
                continue;
            };
            let Ok(windows) = self.children(&app).await else {
                continue;
            };
            let mut showing = false;
            let mut active = false;
            for w in &windows {
                if let Ok(s) = self.states(w).await {
                    showing |= has(&s, SHOWING);
                    active |= has(&s, ACTIVE);
                }
            }
            if showing {
                out.push((app, name, active));
            }
        }
        Ok(out)
    }

    /// Lists the interactive and labelled elements of the app whose name contains `app`,
    /// or of the app with the active window. `hidden` keeps elements scrolled out of view.
    pub async fn elements(
        &self,
        app: Option<&str>,
        all: bool,
        hidden: bool,
    ) -> Result<(String, Vec<Element>)> {
        // Browsers fill a page's tree in lazily after the first query: walk again until it stops growing.
        let (mut name, mut els, has_doc) = self.walk(app, all, hidden).await?;
        if has_doc {
            for _ in 0..3 {
                tokio::time::sleep(Duration::from_millis(150)).await;
                let (n, again, _) = self.walk(app, all, hidden).await?;
                let same = again.len() == els.len();
                (name, els) = (n, again);
                if same {
                    break;
                }
            }
        }
        Ok((name, els))
    }

    /// One walk of the active app, without the re-walks: callers that poll walk again anyway.
    pub async fn snapshot(&self) -> Result<(String, Vec<Element>)> {
        let (name, els, _) = self.walk(None, false, false).await?;
        Ok((name, els))
    }

    async fn walk(
        &self,
        app: Option<&str>,
        all: bool,
        hidden: bool,
    ) -> Result<(String, Vec<Element>, bool)> {
        let apps = self.apps().await?;
        let chosen = match app {
            Some(q) => {
                let q = q.to_lowercase();
                apps.iter().find(|(_, n, _)| n.to_lowercase().contains(&q))
            }
            None => apps
                .iter()
                .find(|(_, _, a)| *a)
                .or(apps.first().filter(|_| !self.active_only)),
        };
        let Some((root, app_name, _)) = chosen else {
            let names: Vec<&str> = apps.iter().map(|(_, n, _)| n.as_str()).collect();
            match app {
                Some(_) => bail!("no matching app with a window; accessible apps: {names:?}"),
                None => {
                    bail!("the active window has no accessibility tree; accessible apps: {names:?}")
                }
            }
        };

        // Walked level by level so each level's calls run concurrently; the tree-position key
        // then restores reading order.
        let mut found: Vec<(Vec<u32>, Element)> = Vec::new();
        let mut level: Vec<(NodeRef, Vec<u32>, bool)> = vec![(root.clone(), Vec::new(), false)];
        let mut seen = 0usize;
        let mut has_doc = false;
        while !level.is_empty() && seen < MAX_NODES {
            seen += level.len();
            let infos = join_all(level.into_iter().map(|(n, key, in_page)| async move {
                let depth = key.len();
                (key, in_page, self.describe(n, depth).await)
            }))
            .await;
            let mut next = Vec::new();
            for (key, in_page, info) in infos {
                let Some((mut el, showing, kids)) = info else {
                    continue;
                };
                let is_doc = showing && el.role.starts_with("document");
                has_doc |= is_doc;
                el.in_page = in_page || is_doc;
                // Background tabs are whole hidden documents: --hidden means "scrolled away", not "other tabs".
                let other_tab = matches!(
                    el.role.as_str(),
                    "document web" | "document frame" | "internal frame"
                );
                if !showing && !key.is_empty() && (!hidden || other_tab) {
                    continue;
                }
                for (i, k) in kids.into_iter().enumerate() {
                    let mut child = key.clone();
                    child.push(i as u32);
                    next.push((k, child, el.in_page));
                }
                if all || el.interesting() {
                    found.push((key, el));
                }
            }
            level = next;
        }
        found.sort_by(|a, b| a.0.cmp(&b.0));
        // GTK nests a label, and sometimes a toggle button, inside a button with the same text:
        // keep one entry, the innermost actionable one.
        let mut deduped: Vec<(Vec<u32>, Element)> = Vec::new();
        for (key, el) in found {
            if let Some((_, prev)) = deduped.last_mut()
                && !all
                && !el.name.is_empty()
                && el.name == prev.name
            {
                if el.role != "label" && (!el.actions.is_empty() || el.editable) {
                    *prev = el;
                }
                continue;
            }
            deduped.push((key, el));
        }
        let out = deduped
            .into_iter()
            .enumerate()
            .map(|(i, (_, mut e))| {
                e.id = i + 1;
                e
            })
            .collect();
        Ok((app_name.clone(), out, has_doc))
    }

    async fn describe(&self, n: NodeRef, depth: usize) -> Option<(Element, bool, Vec<NodeRef>)> {
        let p = self.proxy(&n, ACC).await.ok()?;
        let (states, role, name, ifaces, kids) = tokio::join!(
            p.call::<_, _, Vec<u32>>("GetState", &()),
            p.call::<_, _, String>("GetRoleName", &()),
            p.get_property::<String>("Name"),
            p.call::<_, _, Vec<String>>("GetInterfaces", &()),
            p.call::<_, _, Vec<(String, OwnedObjectPath)>>("GetChildren", &()),
        );
        let states = states.ok()?;
        let role = role.unwrap_or_default();
        let name = name.unwrap_or_default();
        let ifaces = ifaces.unwrap_or_default();
        let showing = has(&states, SHOWING) && has(&states, VISIBLE);
        let kids = kids
            .unwrap_or_default()
            .into_iter()
            .filter(|(_, path)| path.as_str() != "/org/a11y/atspi/null")
            .map(|(bus, path)| NodeRef {
                bus,
                path: path.to_string(),
            })
            .collect();

        let has_iface = |i: &str| ifaces.iter().any(|x| x == i);
        let mut actions = Vec::new();
        if has_iface("org.a11y.atspi.Action")
            && let Ok(a) = self.proxy(&n, "org.a11y.atspi.Action").await
            && let Ok(list) = a
                .call::<_, _, Vec<(String, String, String)>>("GetActions", &())
                .await
        {
            // Firefox gives every node inside a link "click ancestor"; that is not its own action.
            actions = list
                .into_iter()
                .map(|(name, _, _)| name)
                .filter(|s| {
                    !s.is_empty()
                        && !matches!(
                            s.to_lowercase().as_str(),
                            "click ancestor" | "showcontextmenu" | "show context menu"
                        )
                })
                .collect();
        }
        let editable = has_iface("org.a11y.atspi.EditableText") && has(&states, EDITABLE);
        let mut value = None;
        const READABLE: &[&str] = &[
            "paragraph",
            "heading",
            "label",
            "static",
            "list item",
            "table cell",
            "caption",
        ];
        let readable = name.is_empty() && READABLE.contains(&role.as_str());
        if has_iface("org.a11y.atspi.Text")
            && (editable || readable || role.contains("entry") || role.contains("text"))
            && let Ok(t) = self.proxy(&n, "org.a11y.atspi.Text").await
            && let Ok(s) = t.call::<_, _, String>("GetText", &(0i32, -1i32)).await
            && !s.is_empty()
        {
            value = Some(s);
        }

        let flags = [
            (FOCUSED, "focused"),
            (CHECKED, "checked"),
            (SELECTED, "selected"),
            (PRESSED, "pressed"),
            (EXPANDED, "expanded"),
        ];
        let mut st: Vec<&'static str> = flags
            .iter()
            .filter(|(b, _)| has(&states, *b))
            .map(|(_, s)| *s)
            .collect();
        if !has(&states, SENSITIVE) && !has(&states, ENABLED) {
            st.push("disabled");
        }
        Some((
            Element {
                node: n,
                id: 0,
                depth,
                role,
                name,
                states: st,
                actions,
                editable,
                value,
                in_page: false,
            },
            showing,
            kids,
        ))
    }

    pub async fn check(&self, el: &Element) -> Result<()> {
        let (name, role) = tokio::time::timeout(Duration::from_secs(2), self.name_role(&el.node))
            .await
            .context("element did not answer")?
            .context("element is gone; run `golem elements` again")?;
        if name != el.name || role != el.role {
            bail!(
                "#{} changed ({role} {name:?}, was {} {:?}); run `golem elements` again",
                el.id,
                el.role,
                el.name
            );
        }
        Ok(())
    }

    pub async fn press(&self, el: &Element) -> Result<()> {
        self.check(el).await?;
        if el.actions.is_empty() {
            bail!(
                "#{} {} has no action; click it by coordinates",
                el.id,
                el.role
            );
        }
        let a = self.proxy(&el.node, "org.a11y.atspi.Action").await?;
        let ok: bool = a.call("DoAction", &(0i32,)).await?;
        if !ok {
            bail!("#{} refused its action {:?}", el.id, el.actions[0]);
        }
        Ok(())
    }

    pub async fn focus(&self, el: &Element) -> Result<()> {
        self.check(el).await?;
        let c = self.proxy(&el.node, "org.a11y.atspi.Component").await?;
        let ok: bool = c.call("GrabFocus", &()).await.with_context(|| {
            format!(
                "#{} cannot take focus through accessibility in this app; click it",
                el.id
            )
        })?;
        if !ok {
            bail!("#{} refused focus", el.id);
        }
        Ok(())
    }

    /// Replaces the text of an editable element without going through the keyboard.
    pub async fn set_text(&self, el: &Element, text: &str) -> Result<bool> {
        self.check(el).await?;
        if !el.editable {
            return Ok(false);
        }
        let e = self.proxy(&el.node, "org.a11y.atspi.EditableText").await?;
        Ok(e.call("SetTextContents", &(text,)).await?)
    }
}

impl Element {
    fn interesting(&self) -> bool {
        const ROLES: &[&str] = &[
            "button",
            "toggle button",
            "push button",
            "check box",
            "radio button",
            "menu item",
            "check menu item",
            "radio menu item",
            "combo box",
            "entry",
            "password text",
            "text",
            "spin button",
            "slider",
            "link",
            "page tab",
            "list item",
            "tree item",
            "table cell",
            "menu",
            "switch",
            "toggle",
            "search box",
            "heading",
            "label",
            "image",
            "paragraph",
            "static",
            "caption",
        ];
        let named = !self.name.trim().is_empty()
            || self.value.as_deref().is_some_and(|v| !v.trim().is_empty());
        let acting = !self.actions.is_empty() || self.editable;
        acting || (named && ROLES.contains(&self.role.as_str()))
    }

    pub fn mentions(&self, needle_lower: &str) -> bool {
        self.name.to_lowercase().contains(needle_lower)
            || self
                .value
                .as_ref()
                .is_some_and(|v| v.to_lowercase().contains(needle_lower))
    }

    pub fn line(&self) -> String {
        let mut s = format!("#{} {}", self.id, self.role);
        if !self.name.is_empty() {
            s.push_str(&format!(" {:?}", truncate(&self.name, 80)));
        }
        if let Some(v) = &self.value
            && *v != self.name
        {
            let v = truncate(v, if self.editable { 80 } else { 160 });
            if self.editable {
                s.push_str(&format!(" value={v:?}"))
            } else {
                s.push_str(&format!(" {v:?}"))
            }
        }
        if !self.states.is_empty() {
            s.push_str(&format!(" [{}]", self.states.join(",")));
        }
        if self.editable {
            s.push_str(" editable");
        }
        s
    }
}

fn truncate(s: &str, n: usize) -> String {
    let s = s.replace('\n', " ");
    if s.chars().count() > n {
        format!("{}…", s.chars().take(n).collect::<String>())
    } else {
        s
    }
}

fn has(states: &[u32], bit: u32) -> bool {
    states
        .get((bit / 32) as usize)
        .is_some_and(|w| w & (1 << (bit % 32)) != 0)
}
