//! El servidor de un panel: la página, el acceso con usuario y el WebSocket
//! por el que cada navegador recibe cómo es el panel y los valores.
//!
//! Lo suyo cuelga de `<ruta del panel>/_panel/`, para no quitarle sitio a los
//! `http in`: `ws`, `auth/token`, `auth/revoke` y los ficheros de la página.
//!
//! Por el WebSocket todo es JSON. Al conectar, ferrored dice `{"hello":
//! {"name", "auth"}}`. Si `auth` es cierto, espera `{"auth": token}` y contesta
//! `{"auth": "ok"}`, o `{"auth": "fail"}` y cierra. Después manda `{"layout",
//! "values", "user", "operate", "events"}` y, con cada cambio, `{"values": {id:
//! estado}}`. Lo que pasa una vez, como un aviso, va en `{"events": [{"widget",
//! "mark", …}]}`; los del primer mensaje son los que acaban de pasar, que una
//! página recién abierta no enseña.
//!
//! `values` lleva también las páginas y los grupos que ha cambiado un
//! `ui-control`; si es solo para esta pantalla, va en `{"mine": {id: estado}}`,
//! entero cada vez. La página dice en `{"at": id, "query"}` cuál enseña.
//!
//! Las fotos de una `ui-template` van aparte, a trozos y entre lo demás:
//! `{"image": número, "widget", "part", "end"}`. La página contesta `{"got": 1}` a
//! cada uno, y ferrored no adelanta más de [`MAX_PARTS`]: así una foto grande en
//! una red lenta no retrasa los valores ni las órdenes.
//!
//! Una orden va en dos pasos, para que una red que se atasca no la entregue
//! tarde: la página manda `{"order": n, "widget": id, "args"}`, ferrored
//! contesta `{"confirm": n}` y la página, si no han pasado 2 s desde el clic,
//! `{"go": n}`. Solo entonces sale, y ferrored dice `{"done": n}` o
//! `{"failed": n, "reason"}`.
//!
//! Cada [`HEARTBEAT`] va un `{"hb"}` que la página devuelve: así los dos lados
//! notan enseguida una conexión muerta.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, bail};
use bytes::Bytes;
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::header::{ALLOW, CONTENT_TYPE, HOST, HeaderMap, HeaderValue, ORIGIN};
use hyper::upgrade::{OnUpgrade, Upgraded};
use hyper::{Method, Request, Response, StatusCode, Version};
use hyper_util::rt::TokioIo;
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::io::AsyncWrite;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep_until, timeout};
use tracing::{info, warn};

use super::PanelSettings;
use super::control::{Controls, ORDER_TIMEOUT, Order};
use super::layout::Layout;
use super::screens::{Act, Screens, Seen, Tab, View};
use super::store::Event;
use crate::admin::{Session, guard};
use crate::assets::{Asset, assets};
use crate::nodes::http::{HttpResponse, HttpSettings, Pages, mount_pages};
use crate::runtime::NodeContext;
use crate::variant;
use crate::variant::{Object, Variant};
use crate::ws::{self, Frame, read_frame, write_frame};

/// Solo scripts y estilos del propio ferrored, como en el diseñador: aunque un
/// mensaje colara HTML en la página, no podría ejecutar nada.
const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
    img-src 'self' data:; connect-src 'self'; base-uri 'none'; form-action 'none'; \
    frame-ancestors 'none'";

/// Igual, pero deja pedir imágenes a otros sitios: solo en los paneles que
/// tienen una tabla con una columna de imágenes.
const POLICY_IMAGES: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
    img-src 'self' data: https: http:; connect-src 'self'; base-uri 'none'; form-action 'none'; \
    frame-ancestors 'none'";

/// Los ficheros de la página, por su ruta dentro de `_panel/`.
const ASSETS: &[Asset] = assets![
    "index.html" => "panel/index.html",
    "estilo.css" => "panel/estilo.css",
    "js/chart.js" => "panel/js/chart.js",
    "js/choices.js" => "panel/js/choices.js",
    "js/connection.js" => "panel/js/connection.js",
    "js/controls.js" => "panel/js/controls.js",
    "js/dom.js" => "disenador/js/dom.js",
    "js/form.js" => "panel/js/form.js",
    "js/gauge.js" => "panel/js/gauge.js",
    "js/icons.js" => "panel/js/icons.js",
    "js/inputs.js" => "panel/js/inputs.js",
    "js/layout.js" => "panel/js/layout.js",
    "js/led.js" => "panel/js/led.js",
    "js/live.js" => "panel/js/live.js",
    "js/main.js" => "panel/js/main.js",
    "js/nav.js" => "panel/js/nav.js",
    "js/notices.js" => "panel/js/notices.js",
    "js/pie.js" => "panel/js/pie.js",
    "js/progress.js" => "panel/js/progress.js",
    "js/style.js" => "panel/js/style.js",
    "js/table.js" => "panel/js/table.js",
    "js/tabs.js" => "panel/js/tabs.js",
    "js/template.js" => "panel/js/template.js",
    "js/widgets.js" => "panel/js/widgets.js",
    "js/windows.js" => "panel/js/windows.js",
    // uPlot 1.6.32 (MIT), tal como viene en npm.
    "vendor/uPlot.LICENSE" => "panel/vendor/uPlot.LICENSE",
    "vendor/uPlot.min.css" => "panel/vendor/uPlot.min.css",
    "vendor/uPlot.min.js" => "panel/vendor/uPlot.min.js",
];

/// Navegadores conectados a la vez a un panel.
const MAX_CLIENTS: usize = 500;
/// Lo menos que pasa entre dos envíos de valores a un navegador.
const PACE: Duration = Duration::from_millis(100);
/// Cada cuánto se comprueba que la conexión sigue viva.
const HEARTBEAT: Duration = Duration::from_secs(5);
/// Sin noticias del navegador este tiempo, se da por ido.
const SILENCE: Duration = Duration::from_secs(20);
/// Para entrar con usuario antes de cerrar la conexión.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(30);
/// Para que un navegador atascado acepte un envío.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// Lo que ocupa la consulta de una dirección, como mucho.
const MAX_QUERY: usize = 2000;
/// Lo que ocupa cada trozo de una foto.
const PART: usize = 64 * 1024;
/// Los trozos que pueden ir de camino a un navegador.
const MAX_PARTS: usize = 4;
/// Órdenes de un navegador a la vez, sin terminar.
const MAX_ORDERS: usize = 32;

/// Un navegador que acaba de conectar.
struct Client {
    upgrade: OnUpgrade,
    addr: SocketAddr,
    permit: OwnedSemaphorePermit,
}

struct Panel {
    /// El id de su `ui-base`.
    id: String,
    screens: Arc<Screens>,
    layout: Layout,
    controls: Arc<Controls>,
    settings: PanelSettings,
    clients: Arc<Semaphore>,
    /// Los WebSocket recién abiertos, hacia la tarea que los atiende.
    accepted: mpsc::Sender<Client>,
}

/// Monta el panel en el servidor HTTP y atiende a sus navegadores hasta que se
/// para el despliegue.
pub async fn start(layout: Layout, http: &HttpSettings, ctx: &NodeContext) -> Result<()> {
    let settings = http.panel.clone();
    settings.store.retain(|id| layout.knows(id));
    let (accepted, mut incoming) = mpsc::channel(16);
    let panel = Arc::new(Panel {
        id: ctx.id().to_string(),
        screens: Screens::of(ctx),
        layout,
        controls: Controls::of(ctx),
        settings,
        clients: Arc::new(Semaphore::new(MAX_CLIENTS)),
        accepted,
    });
    let serving = panel.clone();
    // Las conexiones van en esta tarea: al cancelarla se cortan todas, y las
    // páginas vuelven a conectar con el despliegue nuevo.
    ctx.spawn(async move {
        let mut clients = JoinSet::new();
        loop {
            tokio::select! {
                Some(Client { upgrade, addr, permit }) = incoming.recv() => {
                    let panel = serving.clone();
                    clients.spawn(async move {
                        let _permit = permit;
                        if let Ok(Ok(upgraded)) = timeout(LOGIN_TIMEOUT, upgrade).await {
                            let _ = panel.attend(upgraded, addr).await;
                        }
                    });
                }
                Some(_) = clients.join_next() => {}
            }
        }
    });

    let owner = panel.clone();
    let handling = panel.clone();
    let pages = Pages {
        owns: Box::new(move |path| owner.owns(path)),
        handler: Arc::new(move |req, peer| {
            let panel = handling.clone();
            Box::pin(async move { panel.handle(req, peer).await })
        }),
    };
    let addr = mount_pages(ctx, http, pages).await?;
    let access = match panel.settings.users {
        Some(_) => "con usuario y contraseña",
        None => "solo desde esta máquina; para abrirlo a la red, --panel-usuarios",
    };
    info!(
        "panel «{}» en http://{addr}{}/ ({access})",
        panel.layout.name, panel.layout.root
    );
    Ok(())
}

impl Panel {
    /// Lo que viene detrás de `<ruta del panel>/_panel/`.
    fn inside<'a>(&self, path: &'a str) -> Option<&'a str> {
        let rest = path.get(self.layout.root.len()..)?;
        path[..self.layout.root.len()]
            .eq_ignore_ascii_case(&self.layout.root)
            .then_some(rest)?
            .strip_prefix("/_panel/")
    }

    fn owns(&self, path: &str) -> bool {
        self.inside(path).is_some() || self.layout.is_page(path)
    }

    async fn handle(&self, req: Request<Incoming>, peer: SocketAddr) -> HttpResponse {
        if let Err(response) = self.check(&req, peer) {
            return *response;
        }
        let path = req.uri().path().to_string();
        let get = req.method() == Method::GET || req.method() == Method::HEAD;
        let inside = self.inside(&path);
        match (inside, &self.settings.users) {
            (Some("auth/token"), Some(users)) if req.method() == Method::POST => {
                users.token(req, peer.ip()).await
            }
            (Some("auth/revoke"), Some(users)) if req.method() == Method::POST => {
                users.revoke(req).await
            }
            _ if !get => {
                let mut response = plain(StatusCode::METHOD_NOT_ALLOWED, "método no permitido");
                response
                    .headers_mut()
                    .insert(ALLOW, HeaderValue::from_static("GET, HEAD"));
                response
            }
            (Some("ws"), _) => self.open(req, peer),
            (Some("index.html"), _) => plain(StatusCode::NOT_FOUND, "no existe"),
            (Some(name), _) => match Asset::find(ASSETS, name) {
                Some(asset) => asset.response(asset.data().await, POLICY),
                None => plain(StatusCode::NOT_FOUND, "no existe"),
            },
            (None, _) => self.index().await,
        }
    }

    /// Rechaza a quien no puede llegar al panel: sin usuarios, cualquiera que
    /// no esté en esta máquina; y siempre, las páginas de otros sitios (ver
    /// [`guard`]).
    fn check(&self, req: &Request<Incoming>, peer: SocketAddr) -> Result<(), Box<HttpResponse>> {
        let headers = req.headers();
        let reject = |text: &str| Err(Box::new(plain(StatusCode::FORBIDDEN, text)));
        if self.settings.users.is_none() && !is_local(req, peer) {
            warn!(
                "panel: rechazada una petición de {peer}: sin --panel-usuarios solo se abre desde esta máquina"
            );
            return reject(
                "Este panel no tiene usuarios, así que solo se abre desde la propia máquina. \
                 Para usarlo desde otras, arranca ferrored con --panel-usuarios <fichero.json>.",
            );
        }
        let allowed = &self.settings.allowed_hosts;
        let host =
            header(headers, HOST.as_str()).or_else(|| req.uri().authority().map(|a| a.as_str()));
        if !host.is_some_and(|h| guard::host_allowed(h, allowed)) {
            warn!("panel: rechazada una petición con Host {host:?}");
            return reject("Nombre de host no permitido; añádelo con --admin-host.");
        }
        let changes = req.method() != Method::GET && req.method() != Method::HEAD;
        let origin = header(headers, ORIGIN.as_str());
        if (changes || self.inside(req.uri().path()) == Some("ws"))
            && !guard::origin_allowed(origin, host, allowed)
        {
            warn!("panel: rechazada una petición desde el origen {origin:?}");
            return reject("Petición desde otro sitio web.");
        }
        Ok(())
    }

    /// La página, que es la misma para todas las rutas: solo cambia dónde
    /// están sus ficheros.
    async fn index(&self) -> HttpResponse {
        let Some(asset) = Asset::find(ASSETS, "index.html") else {
            return plain(StatusCode::NOT_FOUND, "no existe");
        };
        let page = String::from_utf8_lossy(&asset.data().await)
            .replace(
                "{{panel}}",
                &escape(&format!("{}/_panel", self.layout.root)),
            )
            .replace("{{nombre}}", &escape(&self.layout.name));
        let policy = if self.layout.images {
            POLICY_IMAGES
        } else {
            POLICY
        };
        asset.response(Bytes::from(page), policy)
    }

    fn open(&self, req: Request<Incoming>, addr: SocketAddr) -> HttpResponse {
        let Ok(permit) = self.clients.clone().try_acquire_owned() else {
            warn!("panel: hay {MAX_CLIENTS} navegadores conectados y no se admiten más");
            return plain(StatusCode::SERVICE_UNAVAILABLE, "demasiadas conexiones");
        };
        let Some((response, upgrade)) = ws::upgrade(req) else {
            return plain(StatusCode::BAD_REQUEST, "se esperaba un WebSocket");
        };
        match self.accepted.try_send(Client {
            upgrade,
            addr,
            permit,
        }) {
            Ok(()) => response,
            Err(_) => plain(StatusCode::SERVICE_UNAVAILABLE, "vuelve a intentarlo"),
        }
    }

    /// Atiende a un navegador hasta que se va.
    async fn attend(&self, upgraded: Upgraded, addr: SocketAddr) -> Result<()> {
        let screen = format!("{:016x}", fastrand::u64(..));
        let mut connected = None;
        let result = self.talk(upgraded, addr, &screen, &mut connected).await;
        if let Some(client) = connected {
            let act = Act::Lost;
            self.screens.tell(&self.id, &screen, Seen { act, client });
        }
        result
    }

    /// `connected` queda con lo que identifica a la pantalla en cuanto entra.
    async fn talk(
        &self,
        upgraded: Upgraded,
        addr: SocketAddr,
        screen: &str,
        connected: &mut Option<Variant>,
    ) -> Result<()> {
        let (mut reader, mut writer) = tokio::io::split(TokioIo::new(upgraded));
        // Leer un mensaje no se puede interrumpir a medias: va en su propia
        // tarea, que termina con esta.
        let (frames_tx, mut frames) = mpsc::channel(16);
        let mut reading = JoinSet::new();
        reading.spawn(async move {
            while let Ok(frame) = read_frame(&mut reader).await {
                if frames_tx.send(frame).await.is_err() {
                    break;
                }
            }
        });

        let users = self.settings.users.as_ref();
        let hello = json!({"name": self.layout.name, "auth": users.is_some()});
        send(&mut writer, json!({"hello": hello})).await?;

        let session = match users {
            None => None,
            Some(users) => {
                let token = timeout(LOGIN_TIMEOUT, async {
                    loop {
                        if let Frame::Text(text) = frames.recv().await? {
                            break field(&text, "auth")?.as_str().map(str::to_string);
                        }
                    }
                });
                let token = token.await.ok().flatten();
                let session = token
                    .and_then(|token| users.session(&token))
                    .filter(|session| session.can("panel.read"));
                let result = if session.is_some() { "ok" } else { "fail" };
                send(&mut writer, json!({"auth": result})).await?;
                let Some(session) = session else {
                    let _ = write_frame(&mut writer, 0x8, &[]).await;
                    return Ok(());
                };
                Some(session)
            }
        };

        let user = session.as_ref().map(Session::username);
        let operate = session.as_ref().is_none_or(|s| s.can("panel.write"));
        let from = match user {
            Some(user) => format!("«{user}» ({})", addr.ip()),
            None => format!("alguien desde {}", addr.ip()),
        };
        let client = self.client_data(screen, user, addr);
        // Las que esperan a que la página confirme, y las que ya han salido.
        let mut waiting: HashMap<u64, (Instant, String, Value)> = HashMap::new();
        let mut running: JoinSet<(u64, Result<(), String>)> = JoinSet::new();

        // Antes de mirar los valores, para no perder ningún cambio.
        let mut changes = self.settings.store.watch();
        changes.mark_unchanged();
        let (mut events, recent) = self.settings.store.events();
        // Lo último de cada widget, si ha pasado algo desde el último envío.
        let mut happened: IndexMap<String, Value> = IndexMap::new();
        // Lo que un `ui-control` ha cambiado solo para esta pantalla.
        let mut mine = Mine::new();
        let mut mine_changed = false;
        // La página que enseña y la que acaba de decir, a su ritmo.
        let mut view: Option<Arc<View>> = None;
        let mut next_view: Option<Look> = None;
        let mut view_after = Instant::now();
        let recent = recent.iter().filter(|event| self.shows(event));
        let recent: Vec<Value> = recent.map(|event| describe(event)).collect();
        let (values, mut seen) = self.changes(0);
        send(
            &mut writer,
            json!({
                "layout": self.layout.json,
                "values": values,
                "user": user,
                "operate": operate,
                "events": recent,
            }),
        )
        .await?;

        let act = Act::Connect;
        let seen_by = |act| Seen {
            act,
            client: client.clone(),
        };
        self.screens.tell(&self.id, screen, seen_by(act));
        *connected = Some(client.clone());

        // Las fotos que ya tiene, la que se le está mandando y desde dónde, y los
        // trozos que aún no ha recibido.
        let mut images = HashSet::new();
        let mut sending: Option<(String, u64, Arc<str>, usize)> = None;
        let mut look_for_images = true;
        let mut on_the_way = 0;

        let mut next_send = Instant::now() + PACE;
        let mut pending = false;
        let mut heard = Instant::now();
        let mut heartbeat = tokio::time::interval(HEARTBEAT);
        loop {
            tokio::select! {
                frame = frames.recv() => {
                    heard = Instant::now();
                    match frame {
                        Some(Frame::Ping(data)) => write(&mut writer, 0xA, &data).await?,
                        Some(Frame::Text(text)) => {
                            let Ok(message) = serde_json::from_str::<Value>(&text) else {
                                bail!("mensaje no válido");
                            };
                            if let Some(n) = message["order"].as_u64() {
                                let widget = message["widget"].as_str().unwrap_or_default();
                                let refused = if !operate {
                                    Some("tu usuario solo puede mirar")
                                } else if waiting.len() + running.len() >= MAX_ORDERS {
                                    Some("hay demasiadas órdenes en espera")
                                } else {
                                    self.refuses(widget, &mine)
                                };
                                if let Some(reason) = refused {
                                    warn!("panel: rechazada una orden de {from} en «{widget}»: {reason}");
                                    send(&mut writer, json!({"failed": n, "reason": reason})).await?;
                                } else {
                                    let args = message["args"].clone();
                                    waiting.insert(n, (Instant::now(), widget.to_string(), args));
                                    send(&mut writer, json!({"confirm": n})).await?;
                                }
                            } else if let Some(n) = message["go"].as_u64()
                                && let Some((asked, widget, args)) = waiting.remove(&n)
                            {
                                let (done, result) = oneshot::channel();
                                let order = Order {
                                    args,
                                    from: from.clone(),
                                    client: client.clone(),
                                    expires: asked + ORDER_TIMEOUT,
                                    done,
                                };
                                let given = match self.refuses(&widget, &mine) {
                                    Some(reason) => Err(reason.to_string()),
                                    None => self.controls.give(&widget, order),
                                };
                                running.spawn(async move {
                                    let result = match given {
                                        Ok(()) => result.await.unwrap_or_else(|_| Err("ferrored se está parando".into())),
                                        Err(reason) => Err(reason),
                                    };
                                    (n, result)
                                });
                            } else if message["got"] == 1 {
                                on_the_way = on_the_way.saturating_sub(1);
                            } else if let Some(id) = message["at"].as_str()
                                && let Some(at) = self.layout.views.get(id)
                            {
                                let mut at = at.clone();
                                // Quien solo mira no puede mandar nada al flujo,
                                // y la consulta la escribe quien quiera.
                                if operate && is_query(&message["query"]) {
                                    at.payload["query"] = message["query"].clone();
                                }
                                let mut look = Look {
                                    again: message["again"] == true,
                                    tab: read_tab(&message["tab"], &at),
                                    at: Arc::new(at),
                                };
                                // Lo que aún no se ha contado de la misma página.
                                if let Some(before) = next_view.filter(|v| v.at.index == look.at.index) {
                                    look.again &= before.again;
                                    look.tab = look.tab.or(before.tab);
                                }
                                next_view = Some(look);
                            }
                        }
                        Some(Frame::Other) => {}
                        Some(Frame::Close) | None => return Ok(()),
                    }
                }
                Some(Ok((n, result))) = running.join_next() => {
                    // Lo que ha cambiado la orden, antes que su confirmación:
                    // así el mando no vuelve atrás un momento.
                    let (values, version) = self.changes(seen);
                    seen = version;
                    if !values.is_empty() {
                        look_for_images = true;
                        send(&mut writer, json!({"values": values})).await?;
                    }
                    let answer = match result {
                        Ok(()) => json!({"done": n}),
                        Err(reason) => json!({"failed": n, "reason": reason}),
                    };
                    send(&mut writer, answer).await?;
                }
                () = std::future::ready(()), if on_the_way < MAX_PARTS && (look_for_images || sending.is_some()) => {
                    // La que está a medias se termina aunque ya haya otra: si
                    // no, con una red lenta no llegaría ninguna.
                    if sending.is_none() {
                        let ids = self.layout.widgets.iter();
                        sending = self.settings.store.image(ids, &mut images)
                            .map(|(widget, number, image)| (widget, number, image, 0));
                    }
                    let Some((widget, number, image, at)) = &mut sending else {
                        look_for_images = false;
                        continue;
                    };
                    let to = (*at + PART).min(image.len());
                    let end = to == image.len();
                    // Una foto solo lleva ASCII: se puede cortar por cualquier sitio.
                    let part = image.get(*at..to).unwrap_or_default();
                    let message = json!({"image": number, "widget": widget, "part": part, "end": end});
                    on_the_way += 1;
                    *at = to;
                    send(&mut writer, message).await?;
                    if end {
                        images.insert(*number);
                        sending = None;
                        look_for_images = true;
                    }
                }
                _ = ended(session.as_ref()) => {
                    return send(&mut writer, json!({"auth": "fail"})).await;
                }
                changed = changes.changed(), if !pending => {
                    changed?;
                    pending = true;
                }
                event = events.recv() => {
                    // Si se ha quedado atrás, se pierde los más viejos.
                    let Ok(event) = event else { continue };
                    let own = event.screen.as_deref() == Some(screen);
                    if own || event.screen.is_none() {
                        for (id, key, value) in &event.changes {
                            // Lo último que se dice es lo que vale.
                            mine_changed |= if own {
                                mine.insert((id.clone(), *key), *value) != Some(*value)
                            } else {
                                mine.remove(&(id.clone(), *key)).is_some()
                            };
                            pending = true;
                        }
                        if self.shows(&event) && event.body != json!({}) {
                            let news = describe(&event);
                            match (happened.get_mut(&event.widget), news) {
                                // Dos seguidos de un `ui-control` pueden decir
                                // cosas distintas: ir a una página y abrir otra.
                                (Some(Value::Object(before)), Value::Object(mut news)) => {
                                    if let Some(Value::Object(windows)) = before.get("windows") {
                                        let mut all = windows.clone();
                                        if let Some(Value::Object(new)) = news.remove("windows") {
                                            all.extend(new);
                                        }
                                        news.insert("windows".into(), Value::Object(all));
                                    }
                                    before.extend(news);
                                }
                                (_, news) => drop(happened.insert(event.widget.clone(), news)),
                            }
                            pending = true;
                        }
                    }
                }
                _ = sleep_until(view_after), if next_view.is_some() => {
                    view_after = Instant::now() + PACE;
                    if let Some(Look { at, again, tab }) = next_view.take() {
                        let from = view.replace(at.clone());
                        if !again {
                            let act = Act::Page { from, to: at.clone() };
                            self.screens.tell(&self.id, screen, seen_by(act));
                        }
                        if let Some(tab) = tab {
                            self.screens.tell(&self.id, screen, seen_by(Act::Tab { of: at, tab }));
                        }
                    }
                }
                _ = sleep_until(next_send), if pending => {
                    pending = false;
                    let (values, version) = self.changes(seen);
                    seen = version;
                    if !values.is_empty() {
                        look_for_images = true;
                        send(&mut writer, json!({"values": values})).await?;
                        next_send = Instant::now() + PACE;
                    }
                    if std::mem::take(&mut mine_changed) {
                        send(&mut writer, json!({"mine": by_id(&mine)})).await?;
                        next_send = Instant::now() + PACE;
                    }
                    if !happened.is_empty() {
                        let events: Vec<Value> = happened.drain(..).map(|(_, event)| event).collect();
                        send(&mut writer, json!({"events": events})).await?;
                        next_send = Instant::now() + PACE;
                    }
                }
                _ = heartbeat.tick() => {
                    if heard.elapsed() > SILENCE {
                        bail!("el navegador no contesta");
                    }
                    waiting.retain(|_, (asked, ..)| asked.elapsed() < ORDER_TIMEOUT);
                    send(&mut writer, json!({"hb": 1})).await?;
                }
            }
        }
    }

    /// Si un suceso es de este panel.
    fn shows(&self, event: &Event) -> bool {
        self.layout.widgets.contains(&event.widget)
    }

    /// Por qué no se puede mandar ahora en un widget.
    fn refuses(&self, widget: &str, mine: &Mine) -> Option<&'static str> {
        let on = |id: &str, key: &'static str, default: bool| {
            let own = mine.get(&(id.to_string(), key)).copied();
            let set = || self.settings.store.get(id, key)?.as_bool();
            own.or_else(set).unwrap_or(default)
        };
        let part = |id: &str| {
            let (visible, enabled) = self.layout.parts.get(id).copied().unwrap_or((true, true));
            (on(id, "visible", visible), on(id, "enabled", enabled))
        };
        let shut = |(page, group): &(String, String)| {
            // Una página que no sale en el menú se puede usar con su dirección,
            // y una ventana la abre cada pantalla cuando quiere.
            let (visible, enabled) = part(group);
            let tab = self.layout.tabs.get(group);
            !part(page).1
                || !enabled
                || !(visible || self.layout.windows.contains(group))
                || tab.is_some_and(|tab| !part(tab).0)
        };
        if !self.layout.widgets.iter().any(|id| id == widget) {
            Some("ese widget no está en el panel")
        } else if self.layout.places.get(widget).is_some_and(shut)
            || !on(widget, "enabled", true)
            || !on(widget, "visible", true)
        {
            Some("está deshabilitado")
        } else {
            None
        }
    }

    /// Lo que va en `msg._client` de las órdenes de un navegador.
    fn client_data(&self, screen: &str, user: Option<&str>, addr: SocketAddr) -> Variant {
        if !self.layout.client_data {
            return Variant::Null;
        }
        let mut data = Object::new();
        data.insert("socketId".into(), screen.into());
        data.insert(
            "socketIp".into(),
            addr.ip().to_canonical().to_string().into(),
        );
        if let Some(user) = user {
            data.insert("user".into(), variant!({"username": user}));
        }
        Variant::Object(data)
    }

    fn changes(&self, since: u64) -> (serde_json::Map<String, Value>, u64) {
        let ids = self.layout.widgets.iter().chain(self.layout.parts.keys());
        self.settings.store.changes(ids, since)
    }
}

/// Lo que una pantalla dice que enseña.
struct Look {
    at: Arc<View>,
    /// La página ya la había dicho.
    again: bool,
    /// La pestaña, si es otra.
    tab: Option<Tab>,
}

fn read_tab(given: &Value, page: &View) -> Option<Tab> {
    let id = given["id"].as_str()?;
    let index = given["index"].as_u64()? as usize;
    (page.tabs.contains_key(id) && index < page.tabs.len()).then(|| Tab {
        id: id.to_string(),
        index,
    })
}

/// Lo que un `ui-control` ha cambiado para una pantalla: `visible` o `enabled`
/// de cada cosa.
type Mine = HashMap<(String, &'static str), bool>;

fn by_id(mine: &Mine) -> Value {
    let mut found = json!({});
    for ((id, key), value) in mine {
        if found.get(id).is_none() {
            found[id] = json!({});
        }
        found[id][*key] = json!(value);
    }
    found
}

/// Lo que va detrás de `?` en una dirección: unos pocos textos.
fn is_query(query: &Value) -> bool {
    let fields = query.as_object();
    fields.is_some_and(|fields| fields.values().all(Value::is_string))
        && query.to_string().len() <= MAX_QUERY
}

/// Espera a que se acabe la sesión; sin usuarios, nunca.
async fn ended(session: Option<&Session>) {
    match session {
        Some(session) => session.ended().await,
        None => std::future::pending().await,
    }
}

/// Un suceso, como lo recibe la página.
fn describe(event: &Event) -> Value {
    let mut described = event.body.clone();
    described["widget"] = json!(event.widget);
    described["mark"] = json!(event.mark);
    described
}

async fn send<W: AsyncWrite + Unpin>(writer: &mut W, message: Value) -> Result<()> {
    write(writer, 0x1, message.to_string().as_bytes()).await
}

async fn write<W: AsyncWrite + Unpin>(writer: &mut W, opcode: u8, data: &[u8]) -> Result<()> {
    timeout(WRITE_TIMEOUT, write_frame(writer, opcode, data)).await?
}

fn field(text: &str, name: &str) -> Option<Value> {
    serde_json::from_str::<Value>(text)
        .ok()?
        .get_mut(name)
        .map(Value::take)
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

/// La petición sale de esta misma máquina, y no de un proxy que la trae de
/// fuera: los proxys se delatan con sus cabeceras o hablando HTTP/1.0.
fn is_local(req: &Request<Incoming>, peer: SocketAddr) -> bool {
    const PROXY: &[&str] = &[
        "forwarded",
        "via",
        "x-forwarded-for",
        "x-forwarded-host",
        "x-real-ip",
    ];
    peer.ip().to_canonical().is_loopback()
        && req.version() != Version::HTTP_10
        && !PROXY.iter().any(|name| req.headers().contains_key(*name))
}

fn plain(status: StatusCode, text: &str) -> HttpResponse {
    let mut response = Response::new(Full::new(Bytes::from(text.to_string())));
    *response.status_mut() = status;
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_file_of_the_page_is_embedded() {
        crate::assets::assert_all_embedded(ASSETS, "panel");
    }
}
