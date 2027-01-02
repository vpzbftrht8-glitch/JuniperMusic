package player

import (
	"context"
	"encoding/binary"
	"math"
	"slices"
	"sync"
)

// pcmBuffer holds the decoded audio of one song between its decoder and the output, so
// that the end of a song and the start of the next can be read before they are heard,
// and any place in it can be gone back to.
type pcmBuffer struct {
	mu     sync.Mutex
	wake   *sync.Cond
	width  int // bytes per frame
	chunks []pcmChunk
	frames int64 // appended so far
	read   int64 // the output got this far
	ahead  int64 // the most the decoder may be ahead of the output; 0: no limit
	behind int64 // what stays before the output, to seek back to; 0: everything
	tail   int64 // of what is decoded, this much of its end stays for the transition
	done   bool
	err    error
}

type pcmChunk struct {
	first int64
	data  []byte
}

func newBuffer(width int, ahead int64) *pcmBuffer {
	b := &pcmBuffer{width: width, ahead: ahead}
	b.wake = sync.NewCond(&b.mu)
	return b
}

// shape sets the frame size, before the first append.
func (b *pcmBuffer) shape(width int) {
	b.mu.Lock()
	defer b.mu.Unlock()
	b.width = width
}

func (b *pcmBuffer) total() int64 {
	b.mu.Lock()
	defer b.mu.Unlock()
	return b.frames
}

func (b *pcmBuffer) failed() error {
	b.mu.Lock()
	defer b.mu.Unlock()
	return b.err
}

// window lets go of audio more than behind frames before the output, but never of the last
// tail frames, which the transition is made of.
func (b *pcmBuffer) window(behind, tail int64) {
	b.mu.Lock()
	defer b.mu.Unlock()
	b.behind, b.tail = behind, tail
}

// first is the earliest frame still held.
func (b *pcmBuffer) first() int64 {
	b.mu.Lock()
	defer b.mu.Unlock()
	if len(b.chunks) == 0 {
		return 0
	}
	return b.chunks[0].first
}

func (b *pcmBuffer) trim() {
	if b.behind <= 0 {
		return
	}
	floor := min(b.read-b.behind, b.frames-b.tail)
	n := 0
	for n+1 < len(b.chunks) && b.chunks[n+1].first <= floor {
		n++
	}
	if n > 0 {
		b.chunks = slices.Delete(b.chunks, 0, n)
	}
}

// watch wakes everyone waiting on the buffer when ctx ends.
func (b *pcmBuffer) watch(ctx context.Context) func() bool {
	return context.AfterFunc(ctx, b.signal)
}

func (b *pcmBuffer) signal() {
	b.mu.Lock()
	defer b.mu.Unlock()
	b.wake.Broadcast()
}

func (b *pcmBuffer) append(ctx context.Context, data []byte) error {
	b.mu.Lock()
	defer b.mu.Unlock()
	for b.ahead > 0 && b.frames-b.read > b.ahead && ctx.Err() == nil {
		b.wake.Wait()
	}
	if err := ctx.Err(); err != nil {
		return err
	}
	b.chunks = append(b.chunks, pcmChunk{b.frames, slices.Clone(data)})
	b.frames += int64(len(data) / b.width)
	b.wake.Broadcast()
	return nil
}

func (b *pcmBuffer) finish(err error) {
	b.mu.Lock()
	defer b.mu.Unlock()
	b.done, b.err = true, err
	b.wake.Broadcast()
}

// unbounded lets the decoder run to the end of the song.
func (b *pcmBuffer) unbounded() {
	b.mu.Lock()
	defer b.mu.Unlock()
	b.ahead = 0
	b.wake.Broadcast()
}

// next returns up to most frames from frame at, waiting for the decoder. It returns nil
// with a nil error at the end of the song.
func (b *pcmBuffer) next(ctx context.Context, at, most int64) ([]byte, error) {
	b.mu.Lock()
	defer b.mu.Unlock()
	for at >= b.frames && !b.done && ctx.Err() == nil {
		b.wake.Wait()
	}
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	if at >= b.frames {
		return nil, b.err
	}
	i := b.find(at)
	if i < 0 {
		return nil, nil
	}
	chunk := b.chunks[i]
	data := chunk.data[int(at-chunk.first)*b.width:]
	if int64(len(data)/b.width) > most {
		data = data[:int(most)*b.width]
	}
	b.read = at + int64(len(data)/b.width)
	b.trim()
	b.wake.Broadcast()
	return data, nil
}

// find is the index of the chunk holding frame at, or -1.
func (b *pcmBuffer) find(at int64) int {
	i, found := slices.BinarySearchFunc(b.chunks, at, func(c pcmChunk, at int64) int { return int(c.first - at) })
	if !found {
		i--
	}
	return i
}

// wait blocks until the song has at least frames decoded or is finished, and reports how
// many there are.
func (b *pcmBuffer) wait(ctx context.Context, frames int64) (int64, error) {
	b.mu.Lock()
	defer b.mu.Unlock()
	for b.frames < frames && !b.done && ctx.Err() == nil {
		b.wake.Wait()
	}
	if err := ctx.Err(); err != nil {
		return 0, err
	}
	return b.frames, b.err
}

// bytes copies frames [from, to), or nil when they are no longer all there.
func (b *pcmBuffer) bytes(from, to int64) []byte {
	b.mu.Lock()
	defer b.mu.Unlock()
	i := b.find(from)
	if i < 0 || to > b.frames || from >= to {
		return nil
	}
	out := make([]byte, 0, int(to-from)*b.width)
	for ; i < len(b.chunks) && b.chunks[i].first < to; i++ {
		c := b.chunks[i]
		lo := max(from-c.first, 0)
		hi := min(to-c.first, int64(len(c.data)/b.width))
		out = append(out, c.data[int(lo)*b.width:int(hi)*b.width]...)
	}
	return out
}

// samples reads interleaved PCM of the given depth as floating point.
func samples(data []byte, bits uint8) []float32 {
	size := int(bits / 8)
	out := make([]float32, len(data)/size)
	for i := range out {
		out[i] = float32(sample32(data[i*size:], bits)) / (1 << 31)
	}
	return out
}

// sample32 is one sample widened to 32 bits, which loses nothing.
func sample32(data []byte, bits uint8) int32 {
	switch bits {
	case 16:
		return int32(uint32(binary.LittleEndian.Uint16(data)) << 16)
	case 24:
		return int32(uint32(data[0])<<8 | uint32(data[1])<<16 | uint32(data[2])<<24)
	}
	return int32(binary.LittleEndian.Uint32(data))
}

func widen(data []byte, bits uint8) []byte {
	if bits == 32 {
		return data
	}
	size := int(bits / 8)
	out := make([]byte, len(data)/size*4)
	for i := 0; i < len(data)/size; i++ {
		binary.LittleEndian.PutUint32(out[4*i:], uint32(sample32(data[i*size:], bits)))
	}
	return out
}

func pack32(x []float32) []byte {
	out := make([]byte, len(x)*4)
	for i, v := range x {
		s := int64(math.Round(float64(v) * (1 << 31)))
		binary.LittleEndian.PutUint32(out[4*i:], uint32(int32(max(math.MinInt32, min(math.MaxInt32, s)))))
	}
	return out
}

// resampler converts interleaved stereo from one rate to another, a piece at a time, for a
// next song whose rate differs from that of the open output.
type resampler struct {
	step, cut float64
	held      []float32 // input not used up yet
	base      int64     // input frame of held[0]
	out       int64     // output frames made so far
}

const sincHalf = 16

func newResampler(from, to uint32) *resampler {
	step := float64(from) / float64(to)
	return &resampler{step: step, cut: math.Min(1, 1/step)}
}

func (r *resampler) push(in []float32, last bool) []float32 {
	r.held = append(r.held, in...)
	end := r.base + int64(len(r.held)/2)
	var out []float32
	for ; ; r.out++ {
		x := float64(r.out) * r.step
		centre := int64(x)
		if centre+sincHalf >= end && !last || centre >= end {
			break
		}
		var left, right, sum float64
		for j := max(centre-sincHalf+1, r.base); j <= min(centre+sincHalf, end-1); j++ {
			d := x - float64(j)
			w := r.cut
			if d != 0 {
				w = math.Sin(math.Pi*d*r.cut) / (math.Pi * d)
			}
			w *= 0.5 + 0.5*math.Cos(math.Pi*d/sincHalf)
			i := 2 * (j - r.base)
			left, right, sum = left+w*float64(r.held[i]), right+w*float64(r.held[i+1]), sum+w
		}
		if sum != 0 {
			left, right = left/sum, right/sum
		}
		out = append(out, float32(left), float32(right))
	}
	if used := int64(float64(r.out)*r.step) - sincHalf - r.base; used > 0 {
		used = min(used, int64(len(r.held)/2))
		r.held = append(r.held[:0], r.held[2*used:]...)
		r.base += used
	}
	return out
}
