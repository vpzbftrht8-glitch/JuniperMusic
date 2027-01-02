package player

import (
	"context"
	"errors"
	"fmt"
	"math"
	"os"
	"runtime/debug"
	"time"

	"github.com/InkCitrus/apple-music-native-core/automix"
	"github.com/InkCitrus/apple-music-native-core/catalog"
	"github.com/InkCitrus/apple-music-native-core/codec"
	"github.com/InkCitrus/apple-music-native-core/stream"
)

// Transition is how the playing song passes into the next one.
type Transition struct {
	Mode    string  `json:"mode"`    // "", "crossfade" or "automix"
	Seconds float64 `json:"seconds"` // of a crossfade
}

const (
	maxCrossfade = 12.0
	// An AutoMix that was not prepared this long before the end of the song is not made.
	lateChange = time.Minute
	// How far the next song is decoded before it starts to play.
	nextAhead = automix.HeadSeconds + 30
	// Seconds of the playing song kept behind the listener; a seek further back starts
	// the song again.
	keptBehind = 60
	// Frames given to the output at once.
	block = 4096
)

func (t Transition) valid() Transition {
	switch t.Mode {
	case "crossfade":
		if t.Seconds > 0 {
			return Transition{t.Mode, min(t.Seconds, maxCrossfade)}
		}
	case "automix":
		return Transition{Mode: t.Mode}
	}
	return Transition{}
}

// errJumped says a seek took the output away from a write.
var errJumped = errors.New("seek")

// jump seeks inside the audio already decoded, which needs no new download. It reports
// false when the song has to be started again instead.
func (p *Player) jump(ms int64, quality string) bool {
	p.mu.Lock()
	j := p.job
	// A mix being written, or heard but not yet switched to, is left to finish.
	if j == nil || !j.seekable || j.committed || j.change != nil || j.quality != quality || j.sink == nil && j.jumpTo == nil {
		p.mu.Unlock()
		return false
	}
	d, rate := j.playing, int64(j.rate)
	frame := (ms - d.start) * rate / 1000
	// Right at the edge of what is held, the audio could be let go before it is read.
	first := d.buf.first()
	if ms < d.start || frame >= d.buf.total() || first > 0 && frame < first+10*rate {
		p.mu.Unlock()
		return false
	}
	old := j.sink
	if old != nil {
		j.old, j.sink = old, nil
	}
	j.jumpTo, j.offset = &frame, d.start+frame*1000/rate
	p.state.Position = j.offset
	p.mu.Unlock()
	if old != nil {
		old.Abort()
	}
	return true
}

// deck is one song being decoded into memory.
type deck struct {
	id       string
	buf      *pcmBuffer
	source   codec.Format // of the song
	stored   codec.Format // of the audio in buf
	duration int64
	start    int64 // position in the song of frame 0, in milliseconds
	cancel   context.CancelFunc
	done     chan struct{} // the decoder has returned
}

func (d *deck) stop() {
	d.cancel()
	<-d.done
}

// wish is what a job should pass into, and from which song.
type wish struct {
	playing    *deck
	next       string
	transition Transition
}

// planned is a transition ready to be played.
type planned struct {
	wish   wish
	to     *deck
	taken  bool   // the output has it: it is no longer the planner's to drop
	cut    int64  // frame of the playing song where mix begins
	mix    []byte // 32-bit stereo
	resume int64  // frame of the next song where it goes on by itself
	take   int64  // frame of mix from which the next song is the one heard
}

// change is the switch of songs that has been written to the output but not heard yet.
type change struct {
	at       int64 // output frame
	id       string
	offset   int64
	duration int64
	format   codec.Format
}

// decode fills a deck. The normalizer works in the song's own format.
func (p *Player) decode(ctx context.Context, d *deck, input decoding, keys Keys, quality string, onFormat func(codec.Format) error) {
	var level *normalizer
	var resample *resampler
	var written int64
	uploaded := catalog.IsLibraryID(d.id)
	push := func(pcm []byte, last bool) error {
		if resample != nil {
			pcm = pack32(resample.push(samples(pcm, d.source.Bits), last))
		}
		if len(pcm) == 0 {
			return nil
		}
		return d.buf.append(ctx, pcm)
	}
	err := input.Decode(ctx, keys, func(f codec.Format) error {
		if !uploaded && (quality == "aac") != (f.Codec == "aac") {
			return errors.New("selected quality does not match the audio codec")
		}
		d.source, d.stored = f, f
		if err := onFormat(f); err != nil {
			return err
		}
		if d.stored.SampleRate != f.SampleRate {
			resample = newResampler(f.SampleRate, d.stored.SampleRate)
			d.stored.Bits = 32
		}
		d.buf.shape(int(d.stored.Channels) * int(d.stored.Bits/8))
		return nil
	}, func(pcm []byte) error {
		target := p.targetLUFS.Load()
		if level == nil && target != 0 {
			level = p.loudness.start(p.config.Native.Profile, d.id, quality, d.source, d.start == 0 && written == 0)
			if level != nil && written != 0 {
				level.gain = 1
			}
		}
		if level != nil {
			pcm = level.process(pcm, target, false)
		}
		written += int64(len(pcm))
		return push(pcm, false)
	})
	if err == nil && ctx.Err() == nil {
		var tail []byte
		if level != nil {
			tail = level.process(nil, p.targetLUFS.Load(), true)
			p.loudness.remember(p.config.Native.Profile, level)
		}
		err = push(tail, true)
	}
	d.buf.finish(err)
}

func newDeck(parent context.Context, id string, duration, start, ahead int64) (*deck, context.Context) {
	ctx, cancel := context.WithCancel(parent)
	d := &deck{id: id, duration: duration, start: start, cancel: cancel, done: make(chan struct{})}
	d.buf = newBuffer(4, ahead)
	d.buf.watch(ctx)
	return d, ctx
}

// decodeAsync decodes the deck's song in the background.
func (p *Player) decodeAsync(ctx context.Context, d *deck, input decoding, keys Keys, quality string, onFormat func(codec.Format) error) {
	go func() {
		defer close(d.done)
		p.decode(ctx, d, input, keys, quality, onFormat)
	}()
}

func signal(c chan struct{}) {
	select {
	case c <- struct{}{}:
	default:
	}
}

// SetNext says what follows the playing song trackID, and how it should be passed into,
// after the queue or the settings changed. It is ignored for any other song.
func (p *Player) SetNext(trackID, nextID string, t Transition) {
	p.mu.Lock()
	defer p.mu.Unlock()
	j := p.job
	if j == nil || p.state.TrackID != trackID {
		return
	}
	if !catalogID.MatchString(nextID) || nextID == trackID {
		nextID = ""
	}
	asked := wish{next: nextID, transition: t.valid()}
	// Once a transition is being written out, the song it leads to stays. That song may
	// already be heard: what follows it is kept until it is written.
	if j.committed || j.change != nil {
		if j.committed && trackID == j.into {
			j.later = &asked
		}
		return
	}
	if asked == j.asked {
		return
	}
	transition := asked.transition
	// A song put next this close to the end gets no AutoMix: there is no time to prepare it.
	remaining := time.Duration(p.state.Duration-p.positionLocked()) * time.Millisecond
	if nextID != j.asked.next && transition.Mode == "automix" && j.frames > 0 && remaining < lateChange {
		transition = Transition{}
	}
	j.asked, j.nextID, j.transition = asked, nextID, transition
	signal(j.changed)
}

func (p *Player) positionLocked() int64 {
	if p.job == nil || p.job.sink == nil {
		return p.state.Position
	}
	return max(0, p.job.offset+int64(math.Max(0, p.job.sink.Position())*1000))
}

// applyChange moves the state to the next song once the listener hears it.
func (p *Player) applyChange(j *job, now bool) {
	c := j.change
	if c == nil || !now && (j.sink == nil || p.state.Format == nil || j.sink.Position()*float64(j.rate) < float64(c.at)) {
		return
	}
	j.change, j.offset = nil, c.offset
	p.state.TrackID, p.state.Duration = c.id, c.duration
	format := c.format
	p.state.Format = &format
}

// playThrough plays the song of j from input, and the songs it passes into with a
// transition, until one of them ends without one. With an error it returns the song whose
// download or decryption failed, or "" when the output did.
func (p *Player) playThrough(j *job, resolver Resolver, id, quality string, input decoding, keys Keys, duration int64) (string, error) {
	ctx := j.ctx
	var sink codec.Format // what the output was opened for
	opened := make(chan error, 1)
	playing, decoding := newDeck(ctx, id, duration, j.offset, 0)
	go func() {
		defer close(playing.done)
		told := false
		p.decode(decoding, playing, input, keys, quality, func(f codec.Format) error {
			sink = f
			sink.Bits = 32
			err := p.openOutput(j, sink)
			if err == nil {
				p.mu.Lock()
				j.rate = sink.SampleRate
				p.state.Format = &playing.source
				p.mu.Unlock()
			}
			told = true
			opened <- err
			return err
		})
		if !told {
			opened <- playing.buf.err
		}
	}()
	if err := <-opened; err != nil {
		playing.stop()
		if playing.buf.failed() == nil {
			return "", err
		}
		return playing.id, err
	}
	// The planner prepares the next song and the way into it while this one plays.
	plannerCtx, stopPlanner := context.WithCancel(ctx)
	planner := make(chan struct{})
	p.mu.Lock()
	j.playing, j.seekable = playing, true
	p.mu.Unlock()
	defer func() {
		p.mu.Lock()
		j.seekable = false
		p.mu.Unlock()
	}()
	signal(j.changed)
	go func() {
		defer close(planner)
		p.planner(plannerCtx, j, resolver, quality, keys, sink)
	}()
	var next *deck
	defer func() {
		stopPlanner()
		<-planner
		playing.stop()
		if next != nil {
			next.stop()
		}
	}()
	rate := int64(sink.SampleRate)
	playing.buf.window(keptBehind*rate, automix.TailSeconds*rate)
	width := int(sink.Channels) * 4
	var position int64 // frame of the playing song
	for {
		p.mu.Lock()
		if to := j.jumpTo; to != nil {
			// A seek: throw away what the output holds and go on from there in a new one.
			old := j.old
			position, j.jumpTo, j.old, j.frames = *to, nil, nil, 0
			p.mu.Unlock()
			if old != nil {
				old.Close()
			}
			if err := p.openOutput(j, sink); err != nil {
				return "", err
			}
			p.mu.Lock()
			p.state.Format = &playing.source
			p.mu.Unlock()
			continue
		}
		plan := j.plan
		if plan != nil && (plan.wish != (wish{playing, j.nextID, j.transition}) || position > plan.cut) {
			plan = nil
		}
		// A seek past the start of the mix leaves this song to end by itself.
		p.state.Transition = ""
		if plan != nil {
			p.state.Transition = plan.wish.transition.Mode
		}
		commit := plan != nil && position == plan.cut
		if commit {
			j.plan, j.committed, plan.taken = nil, true, true
			j.into, j.later = plan.to.id, nil
		}
		p.mu.Unlock()
		if commit {
			next = plan.to
			end := j.frames + int64(len(plan.mix)/width)
			p.mu.Lock()
			j.change = &change{j.frames + plan.take, next.id, (plan.resume - end) * 1000 / rate, next.duration, next.source}
			p.state.Transition = ""
			p.mu.Unlock()
			for data := plan.mix; len(data) > 0; {
				n := min(len(data), block*width)
				// No seek is taken while the mix is written.
				if err := p.writeOutput(j, sink, data[:n]); err != nil {
					return "", err
				}
				data = data[n:]
			}
			// The next song is the playing one from here: let it decode to its end, and
			// plan the song after it.
			playing.stop()
			playing, next, position = next, nil, plan.resume
			playing.buf.window(keptBehind*rate, automix.TailSeconds*rate)
			playing.buf.unbounded()
			playing.buf.watch(ctx)
			p.mu.Lock()
			j.playing, j.committed, j.nextID, j.asked = playing, false, "", wish{}
			if later := j.later; later != nil {
				j.nextID, j.transition, j.asked, j.later = later.next, later.transition, *later, nil
			}
			p.mu.Unlock()
			signal(j.changed)
			continue
		}
		most := int64(block)
		if plan != nil {
			most = min(most, plan.cut-position)
		}
		data, err := playing.buf.next(ctx, position, most)
		if err != nil {
			return playing.id, err
		}
		if data == nil {
			p.mu.Lock()
			again := j.jumpTo != nil
			j.seekable = again
			p.mu.Unlock()
			if again {
				continue
			}
			return playing.id, nil
		}
		position += int64(len(data) / playing.buf.width)
		if err := p.writeOutput(j, sink, widen(data, playing.stored.Bits)); err != nil && !errors.Is(err, errJumped) {
			return "", err
		}
	}
}

// planner follows what the job should pass into next, one preparation at a time: the
// helper key decrypts one song at a time, so the previous one's decoder has to be gone.
func (p *Player) planner(ctx context.Context, j *job, resolver Resolver, quality string, keys Keys, sink codec.Format) {
	var current wish
	var made *planned
	var attempted struct{ cancel context.CancelFunc }
	attempted.cancel = func() {}
	done := make(chan struct{})
	close(done)
	discard := func() {
		attempted.cancel()
		<-done
		p.mu.Lock()
		unused := made != nil && !made.taken
		if unused && j.plan == made {
			j.plan = nil
			p.state.Transition = ""
		}
		p.mu.Unlock()
		if unused {
			made.to.stop()
		}
		made = nil
	}
	defer discard()
	for {
		select {
		case <-ctx.Done():
			return
		case <-j.changed:
		}
		p.mu.Lock()
		wanted, committed := wish{j.playing, j.nextID, j.transition}, j.committed
		p.mu.Unlock()
		if committed || wanted == current {
			continue
		}
		discard()
		current = wanted
		if wanted.next == "" || wanted.next == wanted.playing.id || wanted.transition.Mode == "" || sink.Channels != 2 {
			continue
		}
		var attempt context.Context
		attempt, attempted.cancel = context.WithCancel(ctx)
		done = make(chan struct{})
		go func(finished chan struct{}) {
			defer close(finished)
			plan, err := p.prepare(attempt, resolver, quality, keys, sink, wanted)
			if attempt.Err() != nil {
				return
			}
			if err != nil {
				fmt.Fprintf(os.Stderr, "no transition: %v\n", err)
			}
			if plan == nil {
				// The next song still starts without a wait.
				p.prepareNext(j, resolver, quality, true, 0)
				return
			}
			made = plan
			p.mu.Lock()
			if attempt.Err() == nil && (wish{j.playing, j.nextID, j.transition}) == wanted {
				j.plan = plan
				p.state.Transition = wanted.transition.Mode
			}
			p.mu.Unlock()
		}(done)
	}
}

// prepare decodes the start of the next song and renders the way into it. It returns a nil
// plan when the two songs are better left as they are.
func (p *Player) prepare(ctx context.Context, resolver Resolver, quality string, keys Keys, sink codec.Format, w wish) (*planned, error) {
	select {
	case <-w.playing.done:
	case <-ctx.Done():
		return nil, ctx.Err()
	}
	if err := w.playing.buf.failed(); err != nil {
		return nil, nil // the song itself reports it
	}
	open := p.openSong
	if open == nil {
		open = p.prepareSong
	}
	input, duration, err := open(ctx, resolver, w.next, quality)
	if err != nil {
		return nil, err
	}
	var voices [2]singing
	if w.transition.Mode == "automix" {
		voices = p.waitVoices(ctx, w.playing.id, w.next)
	}
	rate := int64(sink.SampleRate)
	// The deck outlives this preparation: it is played after the transition. Until then it
	// ends with the preparation.
	next, decoding := newDeck(context.WithoutCancel(ctx), w.next, duration, 0, nextAhead*rate)
	stopWithAttempt := context.AfterFunc(ctx, next.cancel)
	p.decodeAsync(decoding, next, input, keys, quality, func(f codec.Format) error {
		// Windows mixes 44.1 and 48 kHz alike; higher rates are not converted down.
		if f.Channels != 2 || f.SampleRate != sink.SampleRate && max(f.SampleRate, sink.SampleRate) > 48000 {
			return errors.New("the two songs have different formats")
		}
		next.stored.SampleRate = sink.SampleRate
		return nil
	})
	frames, err := next.buf.wait(ctx, automix.HeadSeconds*rate)
	var plan *planned
	if err == nil {
		plan = render(w, next, frames, rate, voices)
		// The analysis works on large copies of both songs; give that memory back now.
		go debug.FreeOSMemory()
	}
	if plan == nil || !stopWithAttempt() {
		next.stop()
		return nil, err
	}
	return plan, nil
}

// prepareSong asks for a song and downloads its start.
func (p *Player) prepareSong(ctx context.Context, resolver Resolver, id, quality string) (decoding, int64, error) {
	media, err := p.resolve(ctx, resolver, id, quality)
	if err != nil {
		return nil, 0, err
	}
	input, err := stream.Prepare(ctx, media, 0, 0)
	if err != nil {
		p.forgetPlan(resolver, id, quality)
		return nil, 0, err
	}
	return input, media.DurationMs, nil
}

func render(w wish, next *deck, frames, rate int64, voices [2]singing) *planned {
	total := w.playing.buf.total()
	from := max(0, total-automix.TailSeconds*rate)
	before := w.playing.buf.bytes(from, total)
	after := next.buf.bytes(0, min(frames, automix.HeadSeconds*rate))
	if before == nil || after == nil || w.playing.stored.Channels != 2 {
		return nil
	}
	tail := &automix.Audio{Rate: int(rate), Data: samples(before, w.playing.stored.Bits)}
	head := &automix.Audio{Rate: int(rate), Data: samples(after, next.stored.Bits)}
	var t automix.Transition
	var ok bool
	if w.transition.Mode == "crossfade" {
		t, ok = automix.Crossfade(tail, head, w.transition.Seconds)
	} else {
		start := float64(w.playing.start)/1000 + float64(from)/float64(rate)
		t, ok = automix.Auto(tail, head, float64(next.duration)/1000, voices[0].voice(start), voices[1].voice(0))
	}
	if !ok {
		return nil
	}
	return &planned{wish: w, to: next, cut: from + int64(t.Cut), mix: pack32(t.Mix), resume: int64(t.Resume), take: int64(t.Take)}
}
