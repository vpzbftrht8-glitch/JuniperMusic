package player

import (
	"context"
	"encoding/binary"
	"math"
	"sync"
	"testing"
	"time"

	"github.com/InkCitrus/apple-music-native-core/codec"
	"github.com/InkCitrus/apple-music-native-core/stream"
)

const testRate = 44100

// square is a song of one steady level, so that the output shows whose sound it carries.
type square struct {
	seconds int
	level   int16
	rate    uint32
}

func (s square) Decode(ctx context.Context, _ stream.Keys, onFormat func(codec.Format) error, emit func([]byte) error) error {
	rate := s.rate
	if rate == 0 {
		rate = testRate
	}
	if err := onFormat(codec.Format{Codec: "alac", SampleRate: rate, Channels: 2, Bits: 16}); err != nil {
		return err
	}
	piece := make([]byte, 4096*4)
	for i := range 4096 {
		// A square wave: loud at every sample, with nothing in the bass to filter.
		v := s.level
		if i/64%2 == 1 {
			v = -v
		}
		binary.LittleEndian.PutUint16(piece[4*i:], uint16(v))
		binary.LittleEndian.PutUint16(piece[4*i+2:], uint16(v))
	}
	for left := s.seconds * int(rate); left > 0; left -= 4096 {
		if err := emit(piece[:min(left, 4096)*4]); err != nil {
			return err
		}
	}
	return ctx.Err()
}

// tape records what is played. It takes no frames past hold until that is raised.
type tape struct {
	mu      sync.Mutex
	wake    *sync.Cond
	levels  []float64 // one per frame
	hold    int       // 0: no limit
	aborted bool
}

func newTape(hold int) *tape {
	o := &tape{hold: hold}
	o.wake = sync.NewCond(&o.mu)
	return o
}

func (o *tape) release(hold int) {
	o.mu.Lock()
	defer o.mu.Unlock()
	o.hold = hold
	o.wake.Broadcast()
}

func (o *tape) Write(data []byte) error {
	o.mu.Lock()
	defer o.mu.Unlock()
	for o.hold > 0 && len(o.levels) >= o.hold && !o.aborted {
		o.wake.Wait()
	}
	if o.aborted {
		return context.Canceled
	}
	for i := 0; i < len(data); i += 8 {
		o.levels = append(o.levels, math.Abs(float64(int32(binary.LittleEndian.Uint32(data[i:]))))/(1<<31))
	}
	return nil
}
func (o *tape) Pause(bool) error     { return nil }
func (o *tape) Volume(float32) error { return nil }
func (o *tape) Position() float64 {
	o.mu.Lock()
	defer o.mu.Unlock()
	return float64(len(o.levels)) / testRate
}
func (o *tape) Abort() {
	o.mu.Lock()
	defer o.mu.Unlock()
	o.aborted = true
	o.wake.Broadcast()
}
func (o *tape) Close() float64 { return 0 }

func (o *tape) level(second float64) float64 {
	o.mu.Lock()
	defer o.mu.Unlock()
	var sum float64
	for _, v := range o.levels[int(second*testRate):][:4096] {
		sum += v
	}
	return sum / 4096
}

type session struct {
	p      *Player
	j      *job
	out    *tape
	result chan error
}

// start plays a 40 s song into the songs of next, holding the output after hold seconds.
func start(t *testing.T, next map[string]square, nextID string, transition Transition, hold int) *session {
	t.Helper()
	out := newTape(hold * testRate)
	p := New(Config{OpenOutput: func(codec.Format, float32) (Output, error) { return out, nil }})
	p.openSong = func(_ context.Context, _ Resolver, id, _ string) (decoding, int64, error) {
		song := next[id]
		return song, int64(song.seconds) * 1000, nil
	}
	ctx, cancel := context.WithCancel(context.Background())
	t.Cleanup(cancel)
	j := &job{ctx: ctx, cancel: cancel, done: make(chan struct{}), nextID: nextID, transition: transition,
		asked: wish{next: nextID, transition: transition}, changed: make(chan struct{}, 1)}
	p.job = j
	p.state = State{Status: "buffering", TrackID: "1", Duration: 40000, Volume: 100}
	s := &session{p, j, out, make(chan error, 1)}
	go func() {
		defer close(j.done)
		_, err := p.playThrough(j, nil, "1", "lossless", square{seconds: 40, level: 16000}, nil, 40000)
		s.result <- err
	}()
	return s
}

func (s *session) until(t *testing.T, what string, ok func() bool) {
	t.Helper()
	for deadline := time.Now().Add(90 * time.Second); !ok(); time.Sleep(5 * time.Millisecond) {
		if time.Now().After(deadline) {
			t.Fatal("timed out waiting for " + what)
		}
	}
}

func (s *session) finish(t *testing.T) float64 {
	t.Helper()
	s.out.release(0)
	select {
	case err := <-s.result:
		if err != nil {
			t.Fatal(err)
		}
	case <-time.After(90 * time.Second):
		t.Fatal("did not end")
	}
	return s.out.Position()
}

func TestSongsOverlapInACrossfade(t *testing.T) {
	s := start(t, map[string]square{"2": {seconds: 40, level: 4000}}, "2", Transition{"crossfade", 4}, 10)
	s.until(t, "the plan", func() bool { return s.p.State().Transition == "crossfade" })
	if got := s.finish(t); math.Abs(got-76) > 0.1 {
		t.Fatalf("played %.2f s", got)
	}
	if first, last := s.out.level(35), s.out.level(41); math.Abs(first-16000.0/32768) > 0.01 || math.Abs(last-4000.0/32768) > 0.01 {
		t.Fatal(first, last)
	}
	if mixed := s.out.level(38); math.Abs(mixed-s.out.level(35)) < 0.02 {
		t.Fatal("no overlap", mixed)
	}
	state := s.p.State()
	if state.TrackID != "2" || state.Duration != 40000 || math.Abs(float64(state.Position)-40000) > 100 || state.Transition != "" {
		t.Fatalf("%+v", state)
	}
}

func TestEverySongPassesIntoTheNext(t *testing.T) {
	songs := map[string]square{"2": {seconds: 30, level: 4000}, "3": {seconds: 30, level: 8000, rate: 48000}}
	s := start(t, songs, "2", Transition{"crossfade", 2}, 10)
	s.until(t, "the plan", func() bool { return s.p.State().Transition != "" })
	s.out.release(50 * testRate)
	s.until(t, "the second song", func() bool { return s.p.State().TrackID == "2" })
	s.p.SetNext("2", "3", Transition{"crossfade", 2})
	s.until(t, "the next plan", func() bool { return s.p.State().Transition != "" })
	// 40 + 30 + 30 seconds with two overlaps of 2; the third song was at another rate.
	if got := s.finish(t); math.Abs(got-96) > 0.1 {
		t.Fatalf("played %.2f s", got)
	}
	if s.p.State().TrackID != "3" || math.Abs(s.out.level(80)-8000.0/32768) > 0.02 {
		t.Fatal(s.p.State().TrackID, s.out.level(80))
	}
}

func TestASongTakenOutOfTheQueueIsNotMixedIn(t *testing.T) {
	s := start(t, map[string]square{"2": {seconds: 40, level: 4000}}, "2", Transition{"crossfade", 4}, 10)
	s.until(t, "the plan", func() bool { return s.p.State().Transition != "" })
	s.p.SetNext("1", "", Transition{"crossfade", 4})
	s.until(t, "the plan to go", func() bool { return s.p.State().Transition == "" })
	if got := s.finish(t); math.Abs(got-40) > 0.1 || s.p.State().TrackID != "1" {
		t.Fatal(got, s.p.State().TrackID)
	}
}

func TestStopDuringATransition(t *testing.T) {
	for _, hold := range []int{1, 10, 37, 45} {
		s := start(t, map[string]square{"2": {seconds: 400, level: 4000}}, "2", Transition{"crossfade", 4}, min(hold, 10))
		if hold > 10 {
			s.until(t, "the plan", func() bool { return s.p.State().Transition != "" })
			s.out.release(hold * testRate)
		}
		if hold > 1 {
			s.until(t, "the output", func() bool { return s.out.Position() >= float64(min(hold, 10)) && s.out.Position() >= float64(hold) })
		}
		stopped := make(chan struct{})
		go func() { s.p.Stop(); close(stopped) }()
		select {
		case <-stopped:
		case <-time.After(10 * time.Second):
			t.Fatal("stop hung at", hold)
		}
	}
}

func TestLateChangeGetsNoAutoMix(t *testing.T) {
	p := New(Config{})
	j := &job{changed: make(chan struct{}, 1), frames: 1}
	p.job = j
	p.state = State{TrackID: "1", Duration: 40000}
	p.SetNext("1", "2", Transition{Mode: "automix"})
	if j.nextID != "2" || j.transition.Mode != "" {
		t.Fatal(j.nextID, j.transition)
	}
	p.SetNext("1", "2", Transition{Mode: "automix"}) // told again: still none
	if j.transition.Mode != "" {
		t.Fatal(j.transition)
	}
	p.SetNext("1", "2", Transition{"crossfade", 3})
	if j.transition.Mode != "crossfade" {
		t.Fatal(j.transition)
	}
}

func TestSeekInTheDecodedSongReopensOnlyTheOutput(t *testing.T) {
	var outputs []*tape
	var mu sync.Mutex
	p := New(Config{OpenOutput: func(codec.Format, float32) (Output, error) {
		mu.Lock()
		defer mu.Unlock()
		limit := 0
		if len(outputs) == 0 {
			limit = 5 * testRate
		}
		outputs = append(outputs, newTape(limit))
		return outputs[len(outputs)-1], nil
	}})
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	j := &job{ctx: ctx, cancel: cancel, done: make(chan struct{}), transition: Transition{"crossfade", 4},
		changed: make(chan struct{}, 1), quality: "lossless"}
	p.job = j
	p.state = State{Status: "buffering", TrackID: "1", Duration: 40000, Volume: 100}
	result := make(chan error, 1)
	go func() {
		_, err := p.playThrough(j, nil, "1", "lossless", square{seconds: 40, level: 16000}, nil, 40000)
		result <- err
	}()
	s := &session{p: p, j: j}
	s.until(t, "the whole song", func() bool {
		p.mu.Lock()
		defer p.mu.Unlock()
		return j.playing != nil && j.playing.buf.total() == 40*testRate && j.frames >= 5*testRate
	})
	if p.jump(30000, "aac") || p.jump(50000, "lossless") {
		t.Fatal("jumped where only a new start would do")
	}
	if !p.jump(30000, "lossless") {
		t.Fatal("did not jump")
	}
	select {
	case err := <-result:
		if err != nil {
			t.Fatal(err)
		}
	case <-time.After(30 * time.Second):
		t.Fatal("did not end")
	}
	mu.Lock()
	defer mu.Unlock()
	if len(outputs) != 2 || math.Abs(outputs[1].Position()-10) > 0.01 {
		t.Fatal(len(outputs), outputs[len(outputs)-1].Position())
	}
	if state := p.State(); state.Position != 40000 {
		t.Fatal(state.Position)
	}
}

// Only a window behind the listener is held, and the end of the song for the transition.
func TestPlayedAudioIsLetGo(t *testing.T) {
	b := newBuffer(4, 0)
	b.window(100, 300)
	ctx := context.Background()
	for range 100 {
		if err := b.append(ctx, make([]byte, 10*4)); err != nil {
			t.Fatal(err)
		}
	}
	read := func(at int64) {
		if data, err := b.next(ctx, at, 10); err != nil || len(data) == 0 {
			t.Fatal(at, len(data), err)
		}
	}
	read(0)
	if b.first() != 0 {
		t.Fatal("let go of what is still to be played")
	}
	read(500)
	if b.first() != 410 {
		t.Fatal("window behind", b.first())
	}
	read(990)
	if b.first() != 700 || b.bytes(700, 1000) == nil {
		t.Fatal("the end must stay", b.first())
	}
	if b.bytes(0, 10) != nil {
		t.Fatal("the start is gone")
	}
}
