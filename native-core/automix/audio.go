// Package automix finds where and how one song should pass into the next, and renders the
// overlap. It only ever looks at the end of the first song and the start of the second.
package automix

// Audio is interleaved stereo.
type Audio struct {
	Rate int
	Data []float32
}

func (a *Audio) Frames() int { return len(a.Data) / 2 }

// Slice copies frames [from, to), padding with silence outside the song.
func (a *Audio) Slice(from, to int) *Audio {
	out := &Audio{a.Rate, make([]float32, max(to-from, 0)*2)}
	lo, hi := max(from, 0), min(to, a.Frames())
	if hi > lo {
		copy(out.Data[(lo-from)*2:], a.Data[lo*2:hi*2])
	}
	return out
}
