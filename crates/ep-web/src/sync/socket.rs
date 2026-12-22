use ep_sync::ClientMessage;
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures_util::{Stream, StreamExt};
use leptos::prelude::document;
use wasm_bindgen::{JsCast, closure::Closure};
use web_sys::{MessageEvent, Url, WebSocket};

#[derive(Debug)]
pub enum SocketEvent {
    Open,
    Text(String),
    /// Etwas anderes als Text.
    Unexpected,
    Closed,
}

/// Ein WebSocket, dessen Ereignisse der Reihe nach warten. Er schließt sich,
/// wenn dieser Wert verschwindet.
pub struct Socket {
    socket: WebSocket,
    events: UnboundedReceiver<SocketEvent>,
    /// Müssen so lange leben, wie der Browser sie aufrufen kann.
    _handlers: Handlers,
}

struct Handlers {
    _on_event: Closure<dyn FnMut(web_sys::Event)>,
    _on_message: Closure<dyn FnMut(MessageEvent)>,
}

impl Socket {
    /// `None`, wenn der Browser die Verbindung gar nicht erst versucht.
    pub fn open() -> Option<Self> {
        let page = document().base_uri().ok()??;
        let url = Url::new_with_base("api/sync", &page).ok()?;
        url.set_protocol(if url.protocol() == "https:" {
            "wss:"
        } else {
            "ws:"
        });
        let socket = WebSocket::new(&url.href()).ok()?;
        let (sender, events) = unbounded();
        let on_event = on_event(sender.clone());
        let on_message = on_message(sender);
        let handler = on_event.as_ref().unchecked_ref();
        socket.set_onopen(Some(handler));
        socket.set_onclose(Some(handler));
        socket.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        Some(Self {
            socket,
            events,
            _handlers: Handlers {
                _on_event: on_event,
                _on_message: on_message,
            },
        })
    }

    /// Scheitert das Senden, ist die Verbindung zu. Das meldet dann
    /// [`Self::next`].
    pub fn send(&self, message: &ClientMessage) {
        let _ = self.socket.send_with_str(&message.to_json());
    }

    pub async fn next(&mut self) -> SocketEvent {
        self.events.next().await.unwrap_or(SocketEvent::Closed)
    }

    /// Wartet gerade kein Ereignis?
    pub fn is_idle(&self) -> bool {
        self.events.size_hint().0 == 0
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        self.socket.set_onopen(None);
        self.socket.set_onclose(None);
        self.socket.set_onmessage(None);
        let _ = self.socket.close();
    }
}

fn on_event(sender: UnboundedSender<SocketEvent>) -> Closure<dyn FnMut(web_sys::Event)> {
    Closure::new(move |event: web_sys::Event| {
        let event = if event.type_() == "open" {
            SocketEvent::Open
        } else {
            SocketEvent::Closed
        };
        let _ = sender.unbounded_send(event);
    })
}

fn on_message(sender: UnboundedSender<SocketEvent>) -> Closure<dyn FnMut(MessageEvent)> {
    Closure::new(move |event: MessageEvent| {
        let text = event.data().as_string();
        let _ = sender.unbounded_send(text.map_or(SocketEvent::Unexpected, SocketEvent::Text));
    })
}
