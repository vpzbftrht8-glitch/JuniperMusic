package automix

import (
	"math"
	"slices"
)

const context = 8.0 // seconds of each song rendered around the transition, for the checks

// lowpass runs forward and backward, so x minus the result has no phase error.
func lowpass(x []float32, rate int, hz float64) []float32 {
	k := math.Tan(math.Pi * hz / float64(rate))
	norm := 1 / (1 + math.Sqrt2*k + k*k)
	b0 := k * k * norm
	a1, a2 := 2*(k*k-1)*norm, (1-math.Sqrt2*k+k*k)*norm
	out := slices.Clone(x)
	n := len(out) / 2
	for c := 0; c < 2; c++ {
		for _, dir := range []int{1, -1} {
			i := 0
			if dir < 0 {
				i = n - 1
			}
			x1 := float64(out[2*i+c])
			x2, y1, y2 := x1, x1, x1
			for ; i >= 0 && i < n; i += dir {
				v := float64(out[2*i+c])
				y := b0*v + 2*b0*x1 + b0*x2 - a1*y1 - a2*y2
				x2, x1, y2, y1 = x1, v, y1, y
				out[2*i+c] = float32(y)
			}
		}
	}
	return out
}

func clamp01(x float64) float64 { return math.Max(0, math.Min(1, x)) }

func fadeIn(x float64) float64  { return math.Sin(clamp01(x) * math.Pi / 2) }
func fadeOut(x float64) float64 { return math.Cos(clamp01(x) * math.Pi / 2) }

// through is the time map that follows the given (output frame, source frame) points and
// runs at the given speeds outside them.
func through(t, s []float64, before, after float64) func(float64) float64 {
	return func(x float64) float64 {
		n := len(t)
		switch {
		case x <= t[0]:
			return s[0] + (x-t[0])*before
		case x >= t[n-1]:
			return s[n-1] + (x-t[n-1])*after
		}
		i, _ := slices.BinarySearch(t, x)
		return s[i-1] + (s[i]-s[i-1])*(x-t[i-1])/(t[i]-t[i-1])
	}
}

// splice replaces the start or end of x by y with a short crossfade at frame at.
func splice(x, y []float32, at, rate int, fromY bool) {
	n := rate / 25
	for i := 0; i < len(x)/2; i++ {
		w := float32(clamp01(float64(i-at) / float64(n)))
		if fromY { // y before at, x after
			w = 1 - w
		}
		for c := 0; c < 2; c++ {
			x[2*i+c] = x[2*i+c]*(1-w) + y[2*i+c]*w
		}
	}
}

// Result is a rendered transition with some of both songs around it.
type Result struct {
	Audio    *Audio
	From, To float64
	// The part that differs from the two songs: it replaces the first from frame cut on,
	// and the second goes on from its frame resume. It takes over at take, inside it.
	begin, end, take int
	cut, resume      int
}

func mixBeat(a, b *Audio, p Plan) Result {
	rate := float64(a.Rate)
	ga, gb := p.A, p.B
	beatsA := ga.Beats
	n := p.Beats
	// Output beats glide from A's period to B's.
	t, sa, sb := []float64{0}, []float64{beatsA[p.OutA] * rate}, []float64{gb.Beats[p.InB] * rate}
	for k := 0; k < n; k++ {
		period := ga.Period * math.Pow(gb.Period/ga.Period, (float64(k)+0.5)/float64(n))
		t = append(t, t[k]+period*rate)
		sa = append(sa, beatsA[p.OutA+k+1]*rate)
		sb = append(sb, gb.Beats[p.InB+k+1]*rate)
	}
	overlap := int(t[n])
	lead := int(context * rate)
	if lead > int(sa[0]) {
		lead = int(sa[0])
	}
	tail := int(context * rate)
	total := lead + overlap + tail

	// A: untouched before the overlap, then following the output beats.
	mapA := through(t, sa, 1, 1)
	ramp := a.Rate / 2
	partA := render(a, func(x float64) float64 { return mapA(x - float64(ramp)) }, overlap+ramp)
	dryA := a.Slice(int(sa[0])-lead, int(sa[0])+overlap).Data
	outA := make([]float32, total*2)
	copy(outA, dryA)
	wetA := make([]float32, (lead+overlap)*2)
	copy(wetA[(lead-ramp)*2:], partA)
	if lead > ramp {
		splice(wetA, dryA, lead-ramp, a.Rate, true)
		copy(outA, wetA)
	}

	// B: following the output beats, then back to the untouched song.
	mapB := through(t, sb, gb.Period/ga.Period, 1)
	after := a.Rate
	partB := render(b, mapB, overlap+after)
	outB := make([]float32, total*2)
	copy(outB[lead*2:], partB)
	nativeFrom := int(math.Round(sb[n])) - lead - overlap
	dryB := b.Slice(nativeFrom, nativeFrom+total).Data
	for i := (lead + overlap) * 2; i < (lead+overlap+after)*2 && i < len(outB); i++ {
		w := float32(clamp01(float64(i/2-lead-overlap-after/2) / (rate / 25)))
		outB[i] = outB[i]*(1-w) + dryB[i]*w
	}
	if (lead+overlap+after)*2 < len(outB) {
		copy(outB[(lead+overlap+after)*2:], dryB[(lead+overlap+after)*2:])
	}

	lowA, lowB := lowpass(outA, a.Rate, 180), lowpass(outB, a.Rate, 180)
	smoothA := lowpass(outA, a.Rate, 4000)
	swap := t[n/2]
	beat := ga.Period * rate
	out := make([]float32, total*2)
	for i := 0; i < total; i++ {
		x := float64(i-lead) / float64(overlap)
		gainA := fadeOut((x - 0.5) * 2)
		gainB := fadeIn(x * 2.2)
		if i < lead {
			gainB = 0
		}
		// The basses change places in the half beat before the downbeat, so that the new
		// kick lands whole and two basses are never heard through a beat.
		s := clamp01((float64(i-lead) - swap + beat/2) / (beat / 2))
		air := 0.6 * clamp01((x-0.5)*2) // A loses its top
		for c := 0; c < 2; c++ {
			j := 2*i + c
			va := float64(outA[j]) - s*float64(lowA[j]) - air*float64(outA[j]-smoothA[j])
			vb := float64(outB[j]) - (1-s)*float64(lowB[j])
			out[j] = float32(va*gainA + vb*gainB)
		}
	}
	fill(out, a.Rate, lead, lead+overlap)
	limit(out, a.Rate)
	ramp = min(ramp, lead)
	settled := after + a.Rate/25
	return Result{Audio: &Audio{a.Rate, out}, From: float64(lead) / rate, To: float64(lead+overlap) / rate,
		begin: lead - ramp, end: lead + overlap + settled, take: int(t[n/2]) + ramp,
		cut: int(sa[0]) - ramp, resume: nativeFrom + lead + overlap + settled}
}

// decks cuts both songs so that the overlap starts at the same frame: A ends the overlap at
// its frame end, B starts it at entry.
func decks(a, b *Audio, end, entry float64, over int) (x, y []float32, lead, length, stop, total int) {
	rate := float64(a.Rate)
	stop = min(int(end*rate), a.Frames())
	length = min(over, stop)
	lead = min(int(context*rate), stop-length)
	total = lead + length + int(context*rate)
	x = a.Slice(stop-length-lead, stop-length-lead+total).Data
	in := int(entry * rate)
	y = b.Slice(in-lead, in-lead+total).Data
	clear(y[:2*lead])
	return
}

func done(a *Audio, out []float32, lead, over, stop int, entry float64) Result {
	limit(out, a.Rate)
	rate := float64(a.Rate)
	return Result{Audio: &Audio{a.Rate, out}, From: float64(lead) / rate, To: float64(lead+over) / rate,
		begin: lead, end: lead + over, take: over / 2,
		cut: stop - over, resume: int(entry*rate) + over}
}

// mixBass is a long crossfade where only one bass plays at a time.
func mixBass(a, b *Audio, end, entry float64) Result {
	x, y, lead, over, stop, total := decks(a, b, end, entry, 6*a.Rate)
	lx, ly := lowpass(x, a.Rate, 180), lowpass(y, a.Rate, 180)
	out := make([]float32, total*2)
	for i := 0; i < total; i++ {
		t := float64(i-lead) / float64(over)
		swap := float32(clamp01((t - 0.4) * 5))
		ga, gb := float32(fadeOut((t-0.3)/0.7)), float32(fadeIn(t/0.7))
		if i < lead {
			gb = 0
		}
		for j := 2 * i; j < 2*i+2; j++ {
			out[j] = (x[j]-swap*lx[j])*ga + (y[j]-(1-swap)*ly[j])*gb
		}
	}
	fill(out, a.Rate, lead, lead+over)
	return done(a, out, lead, over, stop, entry)
}

// mixShort is the plain crossfade.
func mixShort(a, b *Audio, end, entry, seconds float64) Result {
	x, y, lead, over, stop, total := decks(a, b, end, entry, int(seconds*float64(a.Rate)))
	out := make([]float32, total*2)
	for i := 0; i < total; i++ {
		t := float64(i-lead) / float64(over)
		ga, gb := float32(fadeOut(t)), float32(fadeIn(t))
		if i < lead {
			gb = 0
		}
		for j := 2 * i; j < 2*i+2; j++ {
			out[j] = x[j]*ga + y[j]*gb
		}
	}
	return done(a, out, lead, over, stop, entry)
}

// rms is the level of frames [from, to), as far as they exist.
func rms(x []float32, from, to int) float64 {
	from, to = max(from, 0), min(to, len(x)/2)
	if to <= from {
		return 0
	}
	var s float64
	for _, v := range x[2*from : 2*to] {
		s += float64(v) * float64(v)
	}
	return math.Sqrt(s / float64(2*(to-from)))
}

// fill lifts the overlap [from, to) where the two songs together come out quieter than they
// are around it. It never turns anything down, and leaves both ends as they are.
func fill(x []float32, rate, from, to int) {
	around := int(context * float64(rate))
	before, after := rms(x, from-around, from), rms(x, to, to+around)
	step := rate / 4
	n := (to - from) / step
	if before == 0 || after == 0 || n < 2 {
		return
	}
	need := make([]float64, n+1)
	for k := range need {
		need[k] = 1
		if k > 0 && k < n {
			at := from + k*step
			want := before + (after-before)*float64(k)/float64(n)
			need[k] = math.Max(1, math.Min(1.8, want/math.Max(1e-9, rms(x, at-step, at+step))))
		}
	}
	// Smoothed, so that the lift is not heard as pumping.
	gain := slices.Clone(need)
	for k := 1; k < n; k++ {
		gain[k] = (need[k-1] + need[k] + need[k+1]) / 3
	}
	for i := from; i < from+n*step; i++ {
		k, part := (i-from)/step, float64((i-from)%step)/float64(step)
		g := float32(gain[k] + (gain[k+1]-gain[k])*part)
		x[2*i] *= g
		x[2*i+1] *= g
	}
}

// limit turns the volume down just around peaks that would clip.
func limit(x []float32, rate int) {
	const top = 0.98
	n := len(x) / 2
	need := make([]float64, n)
	for i := range need {
		need[i] = 1
		if p := math.Max(math.Abs(float64(x[2*i])), math.Abs(float64(x[2*i+1]))); p > top {
			need[i] = top / p
		}
	}
	look := rate / 200
	release := 1 / (float64(rate) * 0.1)
	g := 1.0
	for i := 0; i < n; i++ {
		target := need[i]
		for j := i + 1; j < min(n, i+look) && target == 1; j++ {
			if need[j] < 1 {
				target = 1 - (1-need[j])*float64(look-(j-i))/float64(look)
			}
		}
		g = math.Min(math.Min(target, need[i]), g+release)
		x[2*i] *= float32(g)
		x[2*i+1] *= float32(g)
	}
}

// hole reports whether the transition drops well below both songs around it, which is heard
// as one song stopping before the other has arrived.
func hole(r Result) bool {
	a := r.Audio
	level := func(from, to float64) float64 {
		var s float64
		lo, hi := max(0, int(from*float64(a.Rate))), min(a.Frames(), int(to*float64(a.Rate)))
		for _, v := range a.Data[2*lo : 2*max(lo, hi)] {
			s += float64(v) * float64(v)
		}
		return math.Sqrt(s / math.Max(1, float64(2*(hi-lo))))
	}
	around := math.Min(level(r.From-6, r.From), level(r.To, r.To+6))
	for t := r.From; t < r.To+1; t += 0.2 {
		if level(t, t+0.4) < around*0.45 {
			return true
		}
	}
	return false
}
