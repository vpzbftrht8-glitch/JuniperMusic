package automix

import (
	"math"
	"math/cmplx"
	"slices"
)

const (
	hop = 512
	win = 2048
)

// Grid is what one part of a song sounds like: its beats and how sure we are of them.
type Grid struct {
	Beats      []float64 // seconds from the start of the song
	Period     float64   // seconds per beat
	Confidence float64   // 0..1
	Down       int       // index of the first downbeat in Beats
	DownSure   float64   // 0..1
	Phrase     int       // index of the first downbeat that starts an 8 bar phrase
	Start, End float64   // where the sound really begins and ends
	Loudness   float64   // RMS of the loud parts
	Pulse      float64   // how strongly the attacks repeat at the tempo, 0..1
}

// repeats is the normalised autocorrelation of x near lag.
func repeats(x []float64, lag float64) float64 {
	m := mean(x)
	var z float64
	for _, v := range x {
		z += (v - m) * (v - m)
	}
	best := -1.0
	for k := max(1, int(lag)-1); k <= int(lag)+2 && k < len(x); k++ {
		var s float64
		for i := k; i < len(x); i++ {
			s += (x[i] - m) * (x[i-k] - m)
		}
		best = math.Max(best, s/float64(len(x)-k)*float64(len(x))/math.Max(1e-12, z))
	}
	return best
}

func (g Grid) BPM() float64 {
	if g.Period == 0 {
		return 0
	}
	return 60 / g.Period
}

func fft(x []complex128) {
	n := len(x)
	for i, j := 1, 0; i < n; i++ {
		bit := n >> 1
		for ; j&bit != 0; bit >>= 1 {
			j ^= bit
		}
		j |= bit
		if i < j {
			x[i], x[j] = x[j], x[i]
		}
	}
	for l := 2; l <= n; l <<= 1 {
		w := cmplx.Exp(complex(0, -2*math.Pi/float64(l)))
		for i := 0; i < n; i += l {
			c := complex(1, 0)
			for k := 0; k < l/2; k++ {
				u, v := x[i+k], x[i+k+l/2]*c
				x[i+k], x[i+k+l/2] = u+v, u-v
				c *= w
			}
		}
	}
}

// features are the onset strength, the low-band onset strength and the loudness per hop.
func features(a *Audio) (onset, low, level []float64) {
	n := a.Frames()/hop + 1
	onset, low, level = make([]float64, n), make([]float64, n), make([]float64, n)
	lowBins := int(150 * win / float64(a.Rate))
	prev := make([]float64, win/2)
	buf := make([]complex128, win)
	// The attacks are measured as if every song were equally loud, so the same song gives
	// the same answers next to any other.
	var all float64
	for _, v := range a.Data {
		all += float64(v) * float64(v)
	}
	gain := 0.2 / math.Max(1e-4, math.Sqrt(all/math.Max(1, float64(len(a.Data)))))
	for f := 0; f < n; f++ {
		centre := f * hop
		var power float64
		for i := range buf {
			j := centre - win/2 + i
			var v float64
			if j >= 0 && j < a.Frames() {
				v = float64(a.Data[2*j]+a.Data[2*j+1]) / 2
			}
			power += v * v
			buf[i] = complex(gain*v*(0.5-0.5*math.Cos(2*math.Pi*float64(i)/win)), 0)
		}
		level[f] = math.Sqrt(power / win)
		fft(buf)
		for k := 1; k < win/2; k++ {
			m := math.Log1p(10 * cmplx.Abs(buf[k]))
			if d := m - prev[k]; d > 0 && f > 0 {
				onset[f] += d
				if k <= lowBins {
					low[f] += d
				}
			}
			prev[k] = m
		}
	}
	// Remove the slowly changing floor so that only the attacks remain.
	smooth := func(x []float64) {
		const r = 20
		src := slices.Clone(x)
		var sum float64
		for i := 0; i < min(r, len(src)); i++ {
			sum += src[i]
		}
		for i := range x {
			if i+r < len(src) {
				sum += src[i+r]
			}
			if i-r-1 >= 0 {
				sum -= src[i-r-1]
			}
			x[i] = math.Max(0, src[i]-sum/float64(min(i+r, len(src)-1)-max(i-r, 0)+1))
		}
	}
	smooth(onset)
	smooth(low)
	return
}

func mean(x []float64) float64 {
	var s float64
	for _, v := range x {
		s += v
	}
	return s / math.Max(1, float64(len(x)))
}

func quantile(x []float64, q float64) float64 {
	if len(x) == 0 {
		return 0
	}
	c := slices.Clone(x)
	slices.Sort(c)
	return c[int(q*float64(len(c)-1))]
}

// tempo is the strongest period of the onset curve, in hops.
func tempo(onset []float64, fps float64) float64 {
	m := mean(onset)
	ac := func(lag int) float64 {
		if lag < 1 || lag >= len(onset) {
			return 0
		}
		var s float64
		for i := lag; i < len(onset); i++ {
			s += (onset[i] - m) * (onset[i-lag] - m)
		}
		return s / float64(len(onset)-lag)
	}
	lo, hi := int(fps*60/200), int(fps*60/60)+1
	best, bestScore := 0, 0.0
	for lag := lo; lag <= hi; lag++ {
		octave := math.Log2(60 * fps / float64(lag) / 120)
		s := (ac(lag) + 0.5*ac(2*lag) + 0.25*ac(4*lag)) * math.Exp(-0.5*octave*octave/0.8)
		if s > bestScore {
			best, bestScore = lag, s
		}
	}
	if best == 0 {
		return 0
	}
	// Sharpen on a long lag, where one hop of error matters much less.
	exact := float64(best)
	for _, k := range []int{2, 4, 8, 16} {
		c := int(math.Round(exact * float64(k)))
		if c+k >= len(onset)/2 {
			break
		}
		top := c
		for l := c - k/2 - 2; l <= c+k/2+2; l++ {
			if ac(l) > ac(top) {
				top = l
			}
		}
		y0, y1, y2 := ac(top-1), ac(top), ac(top+1)
		d := 0.0
		if y0-2*y1+y2 < 0 {
			d = 0.5 * (y0 - y2) / (y0 - 2*y1 + y2)
		}
		exact = (float64(top) + d) / float64(k)
	}
	return exact
}

// track picks beat positions that are both on attacks and evenly spaced (Ellis 2007).
func track(onset []float64, period float64) []float64 {
	n := len(onset)
	norm := math.Sqrt(mean(func() []float64 {
		s := make([]float64, n)
		for i, v := range onset {
			s[i] = v * v
		}
		return s
	}()))
	if norm == 0 {
		return nil
	}
	score, back := make([]float64, n), make([]int, n)
	for i := range score {
		back[i] = -1
		best := 0.0
		for j := max(0, i-int(2*period)); j <= i-int(period/2) && j >= 0; j++ {
			d := math.Log(float64(i-j) / period)
			if s := score[j] - 400*d*d; back[i] < 0 || s > best {
				best, back[i] = s, j
			}
		}
		score[i] = onset[i] / norm * 3
		if back[i] >= 0 {
			score[i] += best
		}
	}
	end := n - 1
	for i := max(0, n-int(2*period)); i < n; i++ {
		if score[i] > score[end] {
			end = i
		}
	}
	var beats []float64
	for i := end; i >= 0; i = back[i] {
		beats = append(beats, float64(i))
	}
	slices.Reverse(beats)
	return beats
}

// settle replaces each beat by a line fitted through its neighbours, removing hop jitter
// while still following a band that drifts.
func settle(beats []float64) []float64 {
	out := slices.Clone(beats)
	for i := range beats {
		lo, hi := max(0, i-12), min(len(beats), i+13)
		var sx, sy, sxx, sxy, n float64
		for j := lo; j < hi; j++ {
			x, y := float64(j-i), beats[j]
			sx, sy, sxx, sxy, n = sx+x, sy+y, sxx+x*x, sxy+x*y, n+1
		}
		if d := n*sxx - sx*sx; d != 0 {
			out[i] = (sy*sxx - sx*sxy) / d
		}
	}
	return out
}

// analyze looks only at [from, to) seconds of the song, as the player will.
func analyze(a *Audio, from, to float64) Grid {
	from = math.Max(0, from)
	to = math.Min(to, float64(a.Frames())/float64(a.Rate))
	part := a.Slice(int(from*float64(a.Rate)), int(to*float64(a.Rate)))
	onset, low, level := features(part)
	fps := float64(a.Rate) / hop
	g := Grid{Start: from, End: to, Loudness: quantile(level, 0.75)}
	gate := math.Max(quantile(level, 0.9)*0.05, 0.001)
	for i, v := range level {
		if v > gate {
			g.Start = from + float64(i)/fps
			break
		}
	}
	for i := len(level) - 1; i >= 0; i-- {
		if level[i] > gate {
			g.End = from + float64(i)/fps
			break
		}
	}
	lag := tempo(onset, fps)
	if lag == 0 {
		return g
	}
	// Only the part with sound takes part, so that a silent tail does not get beats.
	lo, hi := int((g.Start-from)*fps), min(int((g.End-from)*fps)+1, len(onset))
	if hi-lo < int(8*lag) {
		return g
	}
	g.Pulse = math.Max(0, (repeats(onset, lag)+repeats(onset, 2*lag)+repeats(onset, 4*lag))/3)
	raw := track(onset[lo:hi], lag)
	if len(raw) < 8 {
		return g
	}
	beats := settle(raw)
	var off []float64
	for i := 1; i < len(raw); i++ {
		off = append(off, math.Abs(raw[i]-raw[i-1]-lag)/lag)
	}
	var on []float64
	for _, b := range raw {
		i := lo + int(b)
		on = append(on, slices.Max(onset[max(0, i-1):min(len(onset), i+2)]))
	}
	strength := mean(on) / math.Max(1e-9, mean(onset[lo:hi]))
	regular := 1 - math.Min(1, quantile(off, 0.75)*12)
	g.Confidence = math.Max(0, math.Min(1, (strength-1.3)/2.5)) * 0.5
	g.Confidence += regular * 0.5
	if strength < 1.5 {
		g.Confidence *= 0.4
	}
	// Noise, speech and free playing can still put "beats" on their loudest moments, but
	// their attacks do not repeat.
	g.Confidence *= math.Max(0, math.Min(1, (g.Pulse-0.07)/0.13))
	// The attack sits about half a window before the hop that reports it.
	for _, b := range beats {
		g.Beats = append(g.Beats, from+(float64(lo)+b)/fps+float64(win)/4/float64(a.Rate))
	}
	g.Period = (g.Beats[len(g.Beats)-1] - g.Beats[0]) / float64(len(g.Beats)-1)

	// Downbeats carry the most low end and the biggest changes.
	var phase [4]float64
	for i, b := range raw {
		j := lo + int(b)
		kick := slices.Max(low[max(0, j-2):min(len(low), j+3)])
		change := 0.0
		if i > 0 && i+1 < len(raw) {
			before := mean(level[lo+int(raw[i-1]) : j+1])
			after := mean(level[j : lo+int(raw[i+1])+1])
			change = math.Abs(after-before) / math.Max(1e-9, after+before)
		}
		phase[i%4] += kick + change*mean(low)*20
	}
	total := phase[0] + phase[1] + phase[2] + phase[3]
	for i := 1; i < 4; i++ {
		if phase[i] > phase[g.Down] {
			g.Down = i
		}
	}
	if total > 0 {
		g.DownSure = math.Max(0, math.Min(1, (phase[g.Down]/total-0.25)*8))
	}

	// Phrases: parts usually change every 8 bars.
	var bars []float64
	for i := g.Down; i+4 < len(raw); i += 4 {
		bars = append(bars, mean(level[lo+int(raw[i]):lo+int(raw[i+4])+1]))
	}
	var jump [8]float64
	for i := 1; i < len(bars); i++ {
		jump[i%8] += math.Abs(bars[i] - bars[i-1])
	}
	p := 0
	for i := 1; i < 8; i++ {
		if jump[i] > jump[p] {
			p = i
		}
	}
	g.Phrase = g.Down + 4*p
	return g
}
