//! The input cards: each input's picture made small by the steps the output
//! is made by, a few cards each tick.

use super::*;

/// Times a second the input cards and the multiviews are redone, at most.
pub(super) const CARD_RATE: u32 = 6;
/// What a tick may spend on input cards, besides the one it always makes.
pub(super) const CARD_BUDGET: Duration = Duration::from_millis(2);

/// The processor at card size. Each source is made small before anything is
/// done with it, so a scene off air costs a few thousand pixels instead of
/// being composed in full for a picture a few centimetres wide.
#[derive(Default)]
pub(super) struct CardPainter {
    size: (usize, usize),
    cpu: Cpu,
}

impl Painter for CardPainter {
    type Canvas = Frame;

    fn picture_size(&self, _: (usize, usize)) -> (usize, usize) {
        self.size
    }

    fn source(&mut self, f: Arc<Frame>) -> Arc<Frame> {
        if (f.w, f.h) == self.size {
            return f;
        }
        Arc::new(f.thumbnail(self.size.0, self.size.1))
    }

    fn source_nv12(&mut self, n: Arc<Nv12>, _: &dyn Fn() -> Arc<Frame>) -> Arc<Frame> {
        // Only the pixels the card looks at are converted.
        Arc::new(n.thumbnail(self.size.0, self.size.1))
    }

    fn canvas(&mut self, w: usize, h: usize) -> Frame {
        self.cpu.canvas(w, h)
    }

    fn canvas_from(&mut self, p: &Arc<Frame>) -> Frame {
        self.cpu.canvas_from(p)
    }

    fn done(&mut self, c: Frame) -> Arc<Frame> {
        self.cpu.done(c)
    }

    fn black(&mut self, w: usize, h: usize) -> Arc<Frame> {
        self.cpu.black(w, h)
    }

    fn process(&mut self, src: &Arc<Frame>, input: &Input, fill: Option<&Arc<Frame>>) -> Arc<Frame> {
        self.cpu.process(src, input, fill)
    }
}

/// The input cards, and how far the round of them has gone.
#[derive(Default)]
pub(super) struct Cards {
    painter: CardPainter,
    pics: Pictures<CardPainter>,
    /// The fingerprint of each card as last handed to the window.
    shown: HashMap<u64, u64>,
    /// Where the round of cards stopped, how many of the round are still to
    /// do, and how many ticks must pass before the next round may start: see
    /// `update_thumbs`.
    next: usize,
    pub(super) left: usize,
    pub(super) wait: usize,
}

impl Cards {
    /// An input as its card shows it, made at `size`.
    pub(super) fn picture(&mut self, id: u64, c: &Ctx, size: (usize, usize)) -> Option<Arc<Frame>> {
        if self.painter.size != size {
            // Pictures of another size are of no more use.
            self.painter.size = size;
            self.pics = Pictures::default();
        }
        self.pics.picture(&mut self.painter, id, c, 0)
    }

    pub(super) fn forget_closed(&mut self, open: &impl Fn(&u64) -> bool) {
        self.pics.forget_closed(open);
        self.shown.retain(|id, _| open(id));
    }
}

/// A card's size: as wide as a card can be, of the output's shape, wide or
/// vertical.
fn card_size(w: usize, h: usize) -> (usize, usize) {
    let th = (THUMB_W * h / w.max(1)).clamp(1, THUMB_H);
    ((th * w / h.max(1)).max(1), th)
}

impl Engine {
    /// Brings the input cards up to date, a few at a time. Each is a pass
    /// over a picture of the input, a few milliseconds at 1080p, so doing all
    /// of them on one tick made that tick late once enough inputs played: a
    /// round goes on over the ticks after it starts, each spending at most
    /// `budget` (one card at least). A round starts at least `interval` ticks
    /// after the last one started (`fps / CARD_RATE`) and only when the last
    /// one has ended: with `n` inputs and one card per tick a card is redone
    /// every `max(interval, n)` ticks, not every `interval`.
    pub(super) fn update_thumbs(&self, cards: &mut Cards, c: &Ctx, interval: usize, budget: Duration) {
        let order = &c.plan.snap.order;
        cards.wait = cards.wait.saturating_sub(1);
        if cards.left == 0 && cards.wait == 0 {
            cards.left = order.len();
            cards.wait = interval;
        }
        let size = card_size(c.plan.snap.w, c.plan.snap.h);
        let start = Instant::now();
        let mut any = false;
        let mut first = true;
        while cards.left > 0 && !order.is_empty() && (first || start.elapsed() < budget) {
            cards.left -= 1;
            // Where the last round stopped, so every card gets its turn.
            let id = order[cards.next % order.len()];
            cards.next = (cards.next + 1) % order.len();
            let sig = sig(id, c, 0);
            if cards.shown.get(&id) == Some(&sig) {
                continue;
            }
            first = false;
            if let Some(small) = cards.picture(id, c, size) {
                let stamp = self.thumb_clock.fetch_add(1, Ordering::Relaxed) + 1;
                self.thumbs.lock().unwrap().insert(id, (stamp, small));
                cards.shown.insert(id, sig);
                any = true;
            }
        }
        if any {
            self.ping();
        }
    }
}
