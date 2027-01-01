// Package player provides a reusable, headless Apple Music player.
package player

import (
	"context"
	"errors"
	"fmt"
	"github.com/InkCitrus/apple-music-native-core/audio"
	"github.com/InkCitrus/apple-music-native-core/catalog"
	"github.com/InkCitrus/apple-music-native-core/codec"
	"github.com/InkCitrus/apple-music-native-core/native"
	"github.com/InkCitrus/apple-music-native-core/stream"
	"math"
	"os"
	"regexp"
	"sync"
	"sync/atomic"
	"time"
)

type State struct {
	Status      string        `json:"status"`
	TrackID     string        `json:"trackId,omitempty"`
	Live        bool          `json:"live,omitempty"`
	Position    int64         `json:"position"` // milliseconds
	Duration    int64         `json:"duration"`
	Volume      float64       `json:"volume"`           // 0..100
	Format      *codec.Format `json:"format,omitempty"` // source, not a DAC claim
	OutputRate  float64       `json:"outputRate,omitempty"`
	Error       string        `json:"error,omitempty"`
	Transition  string        `json:"transition,omitempty"` // "crossfade" or "automix" once ready
	OutputStats *audio.Stats  `json:"outputStats,omitempty"`
}
type Output interface {
	Write([]byte) error
	Pause(bool) error
	Volume(float32) error
	Position() float64
	Abort()
	Close() float64
}
type Keys interface {
	stream.Keys
	Close()
	Abort()
}
type Resolver interface {
	Resolve(context.Context, string, string) (catalog.Plan, error)
}
type Config struct {
	Native     native.Config
	Resolver   Resolver                                    // nil uses the profile's native session
	OpenKeys   func() (Keys, error)                        // nil starts the SDK helper
	OpenOutput func(codec.Format, float32) (Output, error) // nil uses the system output
}
type job struct {
	ctx    context.Context
	cancel context.CancelFunc
	done   chan struct{}
	sink   Output
	offset int64
	frames int64
	nextID string
	// keysSuspect is set when decoding failed on its own (not the output, the catalog or
	// the download): only then is the native helper restarted after the error.
	keysSuspect bool
	// What follows the song and how, as asked for and as granted.
	transition Transition
	asked      wish
	changed    chan struct{}
	// The state of a job that passes from song to song; rate is the output's.
	rate      uint32
	playing   *deck
	plan      *planned
	committed bool
	change    *change
	into      string // the song being written into, while committed
	later     *wish  // what was asked to follow it
	// A seek inside the decoded audio: the frame to go to and the output to close.
	quality  string
	seekable bool
	jumpTo   *int64
	old      Output
}
type preparedTrack struct {
	id, quality string
	account     string
	until       time.Time
	cancel      context.CancelFunc
	ready       chan struct{}
	duration    int64
	input       *stream.Prepared
}
type keyStartup struct {
	done   chan struct{}
	cancel context.CancelFunc
	keys   Keys
	err    error
}

type Player struct {
	op          sync.Mutex
	playRequest uint64 // protected by op
	mu          sync.Mutex
	config      Config
	state       State
	job         *job
	ahead       *preparedTrack
	radio       *stream.PreparedRadio
	keys        Keys
	keyStartup  *keyStartup
	closed      bool
	plans       map[string]cachedPlan
	targetLUFS  atomic.Int32
	loudness    loudnessCache // accessed only by the single active song decoder
	upload      *downloadedUpload
	// Where songs are sung, for AutoMix; vocalsSet is closed when more arrives.
	vocals    map[string]singing
	vocalsSet chan struct{}
	// openSong stands in for the download of a next song in tests.
	openSong func(context.Context, Resolver, string, string) (decoding, int64, error)
}

// The file of the uploaded song playing now, kept so that a seek or a replay does not
// download it again.
type downloadedUpload struct {
	id, account string
	duration    int64
	file        *stream.Upload
}

// uploader is a resolver that can also find the files of uploaded library songs.
type uploader interface {
	Upload(context.Context, string) (catalog.Upload, error)
}

// decoding is a track whose audio is ready: a catalog stream or an uploaded file.
type decoding interface {
	Decode(context.Context, stream.Keys, func(codec.Format) error, func([]byte) error) error
}

// A resolved track: Resolve costs four round trips (storefront, song, master and media
// playlists), and every seek and every replay of a track asked for them again.
type cachedPlan struct {
	plan  catalog.Plan
	until time.Time
}

const (
	planTTL  = 5 * time.Minute
	maxPlans = 32
	// How long a track prepared ahead stays usable: the rest of the playing track and
	// some, so one prepared at the start of a long track still serves when it ends.
	minAhead = 45 * time.Second
	maxAhead = 6 * time.Minute
	// How long a stop waits for the decoder before it aborts the native helper.
	stopGrace = 3 * time.Second
	// The pause before a song that failed to open is tried once more.
	openRetryDelay = time.Second
)

func planKey(account, id, quality string) string { return account + "\x00" + id + "\x00" + quality }

// resolve answers from the plan cache, or asks the resolver and remembers its answer.
func (p *Player) resolve(ctx context.Context, resolver Resolver, id, quality string) (catalog.Plan, error) {
	key := planKey(accountOf(resolver), id, quality)
	now := time.Now()
	p.mu.Lock()
	if cached, ok := p.plans[key]; ok && now.Before(cached.until) {
		p.mu.Unlock()
		return cached.plan, nil
	}
	p.mu.Unlock()
	plan, err := resolver.Resolve(ctx, id, quality)
	if err != nil {
		return plan, err
	}
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.plans == nil {
		p.plans = map[string]cachedPlan{}
	}
	if len(p.plans) >= maxPlans {
		oldest, first := "", time.Time{}
		for k, cached := range p.plans {
			if now.After(cached.until) {
				delete(p.plans, k)
			} else if oldest == "" || cached.until.Before(first) {
				oldest, first = k, cached.until
			}
		}
		if len(p.plans) >= maxPlans {
			delete(p.plans, oldest)
		}
	}
	p.plans[key] = cachedPlan{plan, now.Add(planTTL)}
	return plan, nil
}

// forgetPlan drops a plan whose download or decoding failed: its addresses may be stale.
func (p *Player) forgetPlan(resolver Resolver, id, quality string) {
	p.mu.Lock()
	delete(p.plans, planKey(accountOf(resolver), id, quality))
	p.mu.Unlock()
}

func aheadFor(remaining time.Duration) time.Duration {
	return min(max(remaining+30*time.Second, minAhead), maxAhead)
}

var catalogID = regexp.MustCompile(`^[0-9]{1,24}$`)

func SupportsQuality(quality string) bool {
	return quality == "hires" || quality == "lossless" || quality == "aac" && codec.HasAAC
}

func accountOf(resolver Resolver) string {
	if client, ok := resolver.(*catalog.Client); ok {
		return client.Tokens.User
	}
	return ""
}

func New(c Config) *Player { return &Player{config: c, state: State{Status: "idle", Volume: 100}} }
func (p *Player) State() State {
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.job != nil {
		p.applyChange(p.job, false)
	}
	s := p.state
	if p.job != nil && p.job.sink != nil {
		if output, ok := p.job.sink.(interface{ Stats() audio.Stats }); ok {
			stats := output.Stats()
			s.OutputStats = &stats
		}
		s.Position = p.positionLocked()
		if s.Duration > 0 && s.Position > s.Duration {
			s.Position = s.Duration
		}
	}
	return s
}

// stopLocked is called with op held; it cancels I/O, discards queued PCM, and
// waits for the old decoder before a new track can use the native key context.
func (p *Player) stopLocked() {
	p.mu.Lock()
	j := p.job
	if j != nil {
		j.cancel()
		if j.sink != nil {
			j.sink.Abort()
		}
	}
	p.mu.Unlock()
	if j != nil {
		select {
		case <-j.done:
		case <-time.After(stopGrace):
			p.mu.Lock()
			keys := p.keys
			p.keys = nil
			p.mu.Unlock()
			if keys != nil {
				keys.Abort()
			}
			<-j.done
		}
	}
	p.mu.Lock()
	if p.job == j {
		p.job = nil
	}
	p.mu.Unlock()
}
func (p *Player) Play(ctx context.Context, id string, position int64, quality string) error {
	return p.PlayWithNext(ctx, id, position, quality, "")
}

func (p *Player) PlayWithNext(ctx context.Context, id string, position int64, quality, nextID string) error {
	p.op.Lock()
	defer p.op.Unlock()
	return p.playLocked(ctx, id, position, quality, nextID, false, Transition{})
}

// PlayInto is PlayWithNext with a transition into the next song.
func (p *Player) PlayInto(ctx context.Context, id string, position int64, quality, nextID string, t Transition) error {
	p.op.Lock()
	defer p.op.Unlock()
	return p.playLocked(ctx, id, position, quality, nextID, false, t)
}

func (p *Player) playLocked(ctx context.Context, id string, position int64, quality, nextID string, paused bool, transition Transition) error {
	if !catalogID.MatchString(id) && !catalog.IsLibraryID(id) {
		return errors.New("unsupported")
	}
	if position < 0 {
		return errors.New("invalid position")
	}
	if !SupportsQuality(quality) {
		return errors.New("unsupported quality")
	}
	if nextID == id || !catalogID.MatchString(nextID) {
		nextID = ""
	}
	p.mu.Lock()
	closed := p.closed
	p.mu.Unlock()
	if closed {
		return errors.New("closed")
	}
	resolver := p.config.Resolver
	if resolver == nil {
		if _, e := catalog.LoadTokens(p.config.Native.Profile); e != nil {
			return e
		}
	}
	p.playRequest++
	p.stopLocked()
	child, cancel := context.WithCancel(ctx)
	transition = transition.valid()
	j := &job{ctx: child, cancel: cancel, done: make(chan struct{}), offset: position, nextID: nextID,
		transition: transition, asked: wish{next: nextID, transition: transition}, changed: make(chan struct{}, 1), quality: quality}
	p.mu.Lock()
	var ahead *preparedTrack
	if a := p.ahead; a != nil {
		if a.quality != quality || time.Now().After(a.until) {
			p.clearAheadLocked()
		} else if a.id == id && position == 0 {
			ahead, p.ahead = a, nil
		} else if a.id != nextID {
			p.clearAheadLocked()
		}
	}
	p.job = j
	if p.upload != nil && p.upload.id != id {
		p.upload = nil // another song: the file's memory goes back
	}
	p.state = State{Status: "buffering", TrackID: id, Position: position, Volume: p.state.Volume}
	if paused {
		p.state.Status = "paused"
	}
	p.mu.Unlock()
	go p.run(j, resolver, id, quality, ahead)
	return nil
}

func (p *Player) clearAheadLocked() {
	if p.ahead != nil {
		p.ahead.cancel()
		p.ahead = nil
	}
}

func (p *Player) prepareNext(j *job, resolver Resolver, quality string, nearEnd bool, remaining time.Duration) {
	p.mu.Lock()
	defer p.mu.Unlock()
	if j.nextID == "" || p.job != j || j.ctx.Err() != nil {
		return
	}
	account := accountOf(resolver)
	if a := p.ahead; a != nil && a.account == account && time.Until(a.until) > 15*time.Second {
		select {
		case <-a.ready:
			if a.input != nil || !nearEnd {
				return
			}
		default:
			return
		}
	}
	p.prepareLocked(context.WithoutCancel(j.ctx), resolver, j.nextID, quality, aheadFor(remaining))
}

// Prepare buffers one idle track in memory without opening an output device.
func (p *Player) Prepare(ctx context.Context, id, quality string) error {
	if id != "" && (!catalogID.MatchString(id) || !SupportsQuality(quality)) {
		return errors.New("unsupported")
	}
	resolver := p.config.Resolver
	if resolver == nil {
		tokens, err := catalog.LoadTokens(p.config.Native.Profile)
		if err != nil {
			return err
		}
		resolver = catalog.New(tokens)
	}
	p.op.Lock()
	defer p.op.Unlock()
	p.mu.Lock()
	defer p.mu.Unlock()
	// After an error the player is idle too: the next track may be prepared.
	if p.closed || p.state.Status != "idle" && p.state.Status != "ended" && p.state.Status != "error" {
		return nil
	}
	if p.keys == nil && p.keyStartup == nil {
		p.beginKeysLocked()
	}
	if id == "" {
		return nil
	}
	if a := p.ahead; a != nil && a.id == id && a.quality == quality &&
		a.account == accountOf(resolver) && time.Until(a.until) > 15*time.Second {
		return nil
	}
	p.prepareLocked(ctx, resolver, id, quality, 2*time.Minute)
	return nil
}

func (p *Player) prepareLocked(parent context.Context, resolver Resolver, id, quality string, keep time.Duration) {
	p.clearAheadLocked()
	ctx, cancel := context.WithTimeout(parent, 10*time.Second)
	a := &preparedTrack{id: id, quality: quality, account: accountOf(resolver), until: time.Now().Add(keep), cancel: cancel, ready: make(chan struct{})}
	p.ahead = a
	go func() {
		defer close(a.ready)
		defer cancel()
		plan, err := p.resolve(ctx, resolver, a.id, a.quality)
		if err == nil && ctx.Err() == nil {
			a.duration = plan.DurationMs
			if a.input, err = stream.Prepare(ctx, plan, 0, 8<<20); err != nil && ctx.Err() == nil {
				p.forgetPlan(resolver, a.id, a.quality)
			}
		}
	}()
}

// uploadedSong is the file of an uploaded song from start seconds, downloaded once.
func (p *Player) uploadedSong(ctx context.Context, resolver Resolver, id string, start float64) (*stream.Upload, int64, error) {
	account := accountOf(resolver)
	p.mu.Lock()
	kept := p.upload
	if kept != nil && (kept.id != id || kept.account != account) {
		kept, p.upload = nil, nil
	}
	p.mu.Unlock()
	if kept != nil {
		file, err := kept.file.At(start)
		return file, kept.duration, err
	}
	files, ok := resolver.(uploader)
	if !ok {
		return nil, 0, errors.New("uploaded songs are not supported")
	}
	where, err := files.Upload(ctx, id)
	if err != nil {
		return nil, 0, err
	}
	file, err := stream.PrepareUpload(ctx, where.URL, where.Extension, start)
	if err != nil {
		return nil, 0, err
	}
	p.mu.Lock()
	// A download that a newer song has replaced must not take that song's place.
	if ctx.Err() == nil {
		p.upload = &downloadedUpload{id, account, where.DurationMs, file}
	}
	p.mu.Unlock()
	return file, where.DurationMs, nil
}

func (p *Player) run(j *job, resolver Resolver, id, quality string, ahead *preparedTrack) {
	defer close(j.done)
	var keys Keys
	var err error
	// Resuming the native SDK refreshes cached API tokens before catalog access.
	if p.config.Resolver == nil {
		keys, err = p.openKeys(j.ctx)
		if err == nil {
			var tokens catalog.Tokens
			tokens, err = catalog.LoadTokens(p.config.Native.Profile)
			if err == nil {
				resolver = catalog.New(tokens)
			}
		}
	}
	var input decoding
	uploaded := catalog.IsLibraryID(id)
	var duration int64
	if err == nil && ahead != nil && ahead.account == accountOf(resolver) {
		// A preparation still under way is the same work a fresh start would do again;
		// it ends within its own timeout, so wait for it rather than download twice.
		select {
		case <-ahead.ready:
			if time.Now().Before(ahead.until) {
				if ahead.input != nil {
					input, duration = ahead.input, ahead.duration
				}
			}
		case <-j.ctx.Done():
		}
	}
	if ahead != nil {
		ahead.cancel()
	}
	if err == nil && uploaded && j.ctx.Err() == nil {
		var ready *stream.Upload
		if ready, duration, err = p.uploadedSong(j.ctx, resolver, id, float64(j.offset)/1000); err == nil {
			input = ready
		}
	}
	// A song that fails to open is asked for once more with fresh addresses: the service
	// and its CDN fail now and then for a moment.
	for attempt := 0; err == nil && input == nil && j.ctx.Err() == nil; attempt++ {
		var plan catalog.Plan
		plan, err = p.resolve(j.ctx, resolver, id, quality)
		if err == nil {
			duration = plan.DurationMs
			var ready *stream.Prepared
			if ready, err = stream.Prepare(j.ctx, plan, float64(j.offset)/1000, 0); err == nil {
				input = ready
			}
			if err != nil && j.ctx.Err() == nil {
				p.forgetPlan(resolver, id, quality)
			}
		}
		if err == nil || attempt == 1 || classify(err) != "unavailable" {
			break
		}
		select {
		case <-j.ctx.Done():
		case <-time.After(openRetryDelay):
			err = nil
		}
	}
	if err == nil && keys == nil && j.ctx.Err() == nil {
		keys, err = p.openKeys(j.ctx)
	}
	var format codec.Format
	through := j.transition.Mode != ""
	if through && err == nil && j.ctx.Err() == nil {
		p.mu.Lock()
		p.state.Duration = duration
		p.mu.Unlock()
		var failed string
		if failed, err = p.playThrough(j, resolver, id, quality, input, keys, duration); err != nil && failed != "" && j.ctx.Err() == nil {
			p.forgetPlan(resolver, failed, quality)
			j.keysSuspect = true
		}
		format.SampleRate = j.rate
	} else if err == nil && j.ctx.Err() == nil {
		p.mu.Lock()
		p.state.Duration = duration
		p.mu.Unlock()
		startedAhead, checkedEnd := false, false
		var callbackErr error
		var level *normalizer
		err = input.Decode(j.ctx, keys, func(f codec.Format) error {
			if !uploaded && (quality == "aac") != (f.Codec == "aac") {
				callbackErr = errors.New("selected quality does not match the audio codec")
				return callbackErr
			}
			format = f
			callbackErr = p.openOutput(j, f)
			return callbackErr
		}, func(pcm []byte) error {
			target := p.targetLUFS.Load()
			if level == nil && target != 0 {
				level = p.loudness.start(p.config.Native.Profile, id, quality, format, j.offset == 0 && j.frames == 0)
				if level != nil && j.frames != 0 {
					level.gain = 1 // fade from the unprocessed samples already queued
				}
			}
			if level != nil {
				pcm = level.process(pcm, target, false)
				if len(pcm) == 0 {
					return nil
				}
			}
			if callbackErr = p.writeOutput(j, format, pcm); callbackErr != nil {
				return callbackErr
			}
			if p.hasNext(j) && j.frames >= int64(format.SampleRate)/2 {
				played := j.offset + j.frames*1000/int64(format.SampleRate)
				nearEnd := duration > 0 && played >= duration-10000
				if !startedAhead || nearEnd && !checkedEnd {
					p.prepareNext(j, resolver, quality, nearEnd, time.Duration(max(duration-played, 0))*time.Millisecond)
					startedAhead = true
					checkedEnd = nearEnd
				}
			}
			return nil
		})
		if level != nil && err == nil && j.ctx.Err() == nil {
			if tail := level.process(nil, p.targetLUFS.Load(), true); len(tail) != 0 {
				callbackErr = p.writeOutput(j, format, tail)
				err = callbackErr
			}
			if err == nil && j.ctx.Err() == nil {
				p.loudness.remember(p.config.Native.Profile, level)
			}
		}
		if err != nil && j.ctx.Err() == nil && (callbackErr == nil || !errors.Is(err, callbackErr)) {
			// The download or the decryption failed: the plan may be stale, and the helper
			// may be what failed.
			p.forgetPlan(resolver, id, quality)
			j.keysSuspect = true
		}
	}
	if err == nil && j.sink != nil {
		if starter, ok := j.sink.(interface{ Start() error }); ok {
			err = starter.Start()
		}
	}
	if err == nil && j.sink != nil {
		// Drain under normal playback controls; Pause/Seek/Stop remain responsive. A device
		// that stops consuming (unplugged, driver stall) would otherwise leave the track
		// "playing" at a frozen position forever.
		last, moved := j.sink.Position(), time.Now()
		for j.ctx.Err() == nil && j.sink.Position()+0.002 < float64(j.frames)/float64(format.SampleRate) {
			select {
			case <-j.ctx.Done():
			case <-time.After(10 * time.Millisecond):
			}
			if position := j.sink.Position(); position != last || p.paused() {
				last, moved = position, time.Now()
			} else if time.Since(moved) > 5*time.Second {
				err = errors.New("audio output stalled")
				break
			}
		}
	}
	p.finishJob(j, err)
}

func (p *Player) hasNext(j *job) bool {
	p.mu.Lock()
	defer p.mu.Unlock()
	return j.nextID != ""
}

func (p *Player) openOutput(j *job, f codec.Format) error {
	if err := j.ctx.Err(); err != nil {
		return err
	}
	// Opening a Windows device may block. State, Stop and volume changes
	// must still reach the player while the driver is working.
	p.mu.Lock()
	volume := p.state.Volume
	p.mu.Unlock()
	var sink Output
	var err error
	if p.config.OpenOutput != nil {
		sink, err = p.config.OpenOutput(f, float32(volume/100))
	} else {
		// A failed device returns a nil *audio.Sink; stored in the interface it would not
		// compare equal to nil, and Stats/Position on it would crash the core.
		var device *audio.Sink
		if device, err = audio.New(f.SampleRate, f.Channels, f.Bits, float32(volume/100)); err == nil && device != nil {
			sink = device
		}
	}
	if err != nil {
		return err
	}
	if sink == nil {
		return errors.New("audio output unavailable")
	}
	rate := audio.HardwareRate()
	p.mu.Lock()
	if j.ctx.Err() != nil || p.job != j {
		p.mu.Unlock()
		sink.Abort()
		sink.Close()
		return context.Canceled
	}
	defer p.mu.Unlock()
	j.sink = sink
	p.state.Format = &f
	p.state.OutputRate = rate
	if volume != p.state.Volume {
		if err := sink.Volume(float32(p.state.Volume / 100)); err != nil {
			return err
		}
	}
	if p.state.Status == "paused" {
		return j.sink.Pause(true)
	}
	return nil
}

func (p *Player) writeOutput(j *job, format codec.Format, pcm []byte) error {
	if err := j.ctx.Err(); err != nil {
		return err
	}
	p.mu.Lock()
	sink, jumped := j.sink, j.jumpTo != nil
	p.mu.Unlock()
	if jumped || sink == nil {
		return errJumped
	}
	err := sink.Write(pcm)
	p.mu.Lock()
	if j.jumpTo != nil {
		p.mu.Unlock()
		return errJumped
	}
	if err != nil {
		p.mu.Unlock()
		return err
	}
	j.frames += int64(len(pcm)) / (int64(format.Channels) * int64(format.Bits/8))
	if j.frames > 0 && p.state.Status == "buffering" {
		p.state.Status = "playing"
	}
	p.mu.Unlock()
	return nil
}

func (p *Player) finishJob(j *job, err error) {
	p.mu.Lock()
	p.applyChange(j, err == nil && j.ctx.Err() == nil)
	p.state.Transition = ""
	if j.old != nil {
		defer j.old.Close()
		j.old = nil
	}
	sink := j.sink
	if sink != nil {
		if output, ok := sink.(interface{ Stats() audio.Stats }); ok {
			stats := output.Stats()
			p.state.OutputStats = &stats
		}
		j.sink = nil
	}
	var discard Keys
	if j.ctx.Err() == nil {
		if err != nil {
			p.clearAheadLocked()
			p.state.Status = "error"
			p.state.Error = classify(err)
			// The app gets only the class; its log takes this line from stderr.
			fmt.Fprintf(os.Stderr, "playback failed: %v\n", err)
			if !p.state.Live && j.keysSuspect && p.keys != nil {
				discard = p.keys
				p.keys = nil
			}
		} else {
			p.state.Status = "ended"
			p.state.Position = p.state.Duration
		}
	}
	p.mu.Unlock()
	// Detached from the state above, still owned by this job until done closes.
	if sink != nil {
		if j.ctx.Err() != nil || err != nil {
			sink.Abort()
		}
		sink.Close()
	}
	if discard != nil {
		discard.Close()
	}
}
func (p *Player) paused() bool {
	p.mu.Lock()
	defer p.mu.Unlock()
	return p.state.Status == "paused"
}

func classify(err error) string {
	if errors.Is(err, catalog.ErrTrackUnavailable) {
		return "trackUnavailable"
	}
	switch err.Error() {
	case "signIn":
		return "signIn"
	case "sessionRefresh":
		return "sessionRefresh"
	default:
		return "unavailable"
	}
}
func (p *Player) Pause(paused bool) error {
	p.op.Lock()
	defer p.op.Unlock()
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.job == nil || p.state.Status == "ended" || p.state.Status == "error" {
		return nil
	}
	if p.job.sink != nil {
		if err := p.job.sink.Pause(paused); err != nil {
			return err
		}
	}
	if paused {
		p.state.Status = "paused"
	} else if p.job.frames == 0 {
		p.state.Status = "buffering"
	} else {
		p.state.Status = "playing"
	}
	return nil
}
func (p *Player) Volume(percent float64) error {
	if math.IsNaN(percent) || math.IsInf(percent, 0) || percent < 0 || percent > 100 {
		return errors.New("invalid volume")
	}
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.job != nil && p.job.sink != nil {
		if err := p.job.sink.Volume(float32(percent / 100)); err != nil {
			return err
		}
	}
	p.state.Volume = percent
	return nil
}
func (p *Player) Seek(ctx context.Context, ms int64, quality string) error {
	p.op.Lock()
	defer p.op.Unlock()
	return p.seekLocked(ctx, ms, quality)
}

func (p *Player) seekLocked(ctx context.Context, ms int64, quality string) error {
	s := p.State()
	if s.TrackID == "" {
		return nil
	}
	if s.Live {
		return errors.New("unsupported")
	}
	if s.Duration > 0 && ms >= s.Duration {
		return errors.New("invalid position")
	}
	p.mu.Lock()
	nextID, transition := "", Transition{}
	if p.job != nil && p.state.TrackID == s.TrackID {
		nextID, transition = p.job.asked.next, p.job.asked.transition
	}
	p.mu.Unlock()
	if s.Status != "ended" && s.Status != "error" && p.jump(ms, quality) {
		return nil
	}
	return p.playLocked(ctx, s.TrackID, ms, quality, nextID, s.Status == "paused", transition)
}
func (p *Player) Stop() {
	p.op.Lock()
	defer p.op.Unlock()
	p.playRequest++
	p.stopLocked()
	p.mu.Lock()
	p.clearAheadLocked()
	p.radio = nil
	p.state = State{Status: "idle", Volume: p.state.Volume}
	p.mu.Unlock()
}
func (p *Player) Release() { p.release(false) }
func (p *Player) Close()   { p.release(true) }
func (p *Player) release(closed bool) {
	p.op.Lock()
	defer p.op.Unlock()
	p.playRequest++
	p.stopLocked()
	p.mu.Lock()
	p.clearAheadLocked()
	p.radio = nil
	p.closed = closed
	p.loudness = loudnessCache{}
	p.state = State{Status: "idle", Volume: p.state.Volume}
	keys := p.keys
	startup := p.keyStartup
	p.keys = nil
	p.keyStartup = nil
	p.mu.Unlock()
	if startup != nil {
		startup.cancel()
		<-startup.done
	}
	if keys != nil {
		keys.Close()
	}
}

func (p *Player) openKeys(ctx context.Context) (Keys, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	p.mu.Lock()
	if p.closed {
		p.mu.Unlock()
		return nil, errors.New("closed")
	}
	if keys := p.keys; keys != nil {
		p.mu.Unlock()
		return keys, nil
	}
	startup := p.keyStartup
	if startup == nil {
		startup = p.beginKeysLocked()
	}
	p.mu.Unlock()
	select {
	case <-startup.done:
		return startup.keys, startup.err
	case <-ctx.Done():
		return nil, ctx.Err()
	}
}

func (p *Player) beginKeysLocked() *keyStartup {
	ctx, cancel := context.WithCancel(context.Background())
	startup := &keyStartup{done: make(chan struct{}), cancel: cancel}
	p.keyStartup = startup
	go func() {
		defer close(startup.done)
		var keys Keys
		var err error
		if p.config.OpenKeys != nil {
			keys, err = p.config.OpenKeys()
		} else {
			// The helper's own startup allows 40 s; a cold start under an antivirus scan can
			// take longer than 20 s and would otherwise start over from scratch every time.
			timeout := time.AfterFunc(40*time.Second, cancel)
			session, startupErr := native.StartContext(ctx, p.config.Native)
			timeout.Stop()
			err = startupErr
			if session != nil {
				keys = session
			}
			if err != nil && err.Error() == "native initialization failed: account_tokens/native_tokens_unavailable" {
				err = errors.New("sessionRefresh")
			}
		}
		p.mu.Lock()
		if p.keyStartup == startup && !p.closed {
			p.keyStartup = nil
			if err == nil && ctx.Err() == nil {
				startup.keys = keys
				p.keys = keys
				p.mu.Unlock()
				return
			}
		}
		p.mu.Unlock()
		cancel()
		if keys != nil {
			keys.Close()
		}
		if err == nil {
			err = context.Canceled
		}
		startup.err = err
	}()
	return startup
}
