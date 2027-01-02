package automix

import "math"

// maxSkip is how much of a song may be left out at either side of a transition.
const (
	maxSkip     = 30.0
	maxLongSkip = 60.0
)

// full says, for every half second of the part, whether the song is really going there:
// close to its usual volume and with its usual amount of attacks. Quiet or slowly building
// intros and trailing outros are not.
func full(a *Audio, from, to, quiet, sparse float64) []bool {
	part := a.Slice(int(from*float64(a.Rate)), int(to*float64(a.Rate)))
	onset, _, level, _ := features(part)
	fps := float64(a.Rate) / hop
	step, win := int(fps/2), int(fps*3)
	var loud, busy []float64
	for i := 0; i+win <= len(level); i += step {
		loud = append(loud, mean(level[i:i+win]))
		busy = append(busy, mean(onset[i:i+win]))
	}
	l, b := quantile(loud, 0.75), quantile(busy, 0.75)
	out := make([]bool, len(loud))
	for i := range out {
		out[i] = loud[i] >= quiet*l && busy[i] >= sparse*b
	}
	return out
}

// fullStart is where something really happens in the song: it is close to its usual volume,
// attacks and bass. start is where its sound begins. Up to half a minute is skipped, or a
// minute of a long song whose intro is that long.
func fullStart(a *Audio, start, length float64) float64 {
	to := math.Min(float64(a.Frames())/float64(a.Rate), start+90)
	bass := lows(a, to)
	for i, ok := range full(a, 0, to, 0.8, 0.7) {
		if !ok || i < len(bass) && !bass[i] {
			continue
		}
		// The window is 3 s long; its middle is where the change is heard.
		t := float64(i) * 0.5
		skip := t + 1.5 - start
		if t <= start+2 || skip > maxLongSkip || skip > maxSkip && skip > length/4 {
			return start
		}
		return t + 1.5
	}
	return start
}

// lows says, like full, where the bass and the kick drum are in.
func lows(a *Audio, to float64) []bool {
	part := a.Slice(0, int(to*float64(a.Rate)))
	low := lowpass(part.Data, a.Rate, 150)
	step, win := a.Rate/2, a.Rate*3
	var level []float64
	for i := 0; i+win <= len(low)/2; i += step {
		var sum float64
		for j := i; j < i+win; j++ {
			sum += float64(low[2*j]) * float64(low[2*j])
		}
		level = append(level, math.Sqrt(sum/float64(win)))
	}
	usual := quantile(level, 0.75)
	out := make([]bool, len(level))
	for i := range out {
		out[i] = level[i] >= 0.6*usual
	}
	return out
}

// fullEnd is where the song stops going; end is where its sound ends.
func fullEnd(a *Audio, end float64) float64 {
	from := math.Max(0, end-90)
	f := full(a, from, end, 0.65, 0.3)
	for i := len(f) - 1; i >= 0; i-- {
		if f[i] {
			t := from + float64(i)*0.5 + 1.5
			if end-t <= 3 || end-t > maxSkip {
				return end
			}
			return t
		}
	}
	return end
}

// audible is where the sound of the song really begins and ends.
func audible(a *Audio) (float64, float64) {
	peak := loudness(a)
	gate := float32(math.Max(peak*0.08, 0.002))
	first, last := 0, a.Frames()-1
	for first < last && abs32(a.Data[2*first]) < gate && abs32(a.Data[2*first+1]) < gate {
		first++
	}
	for last > first && abs32(a.Data[2*last]) < gate && abs32(a.Data[2*last+1]) < gate {
		last--
	}
	return float64(first) / float64(a.Rate), float64(last) / float64(a.Rate)
}

func abs32(v float32) float32 { return max(v, -v) }

// loudness is the RMS of the louder half-second blocks, so quiet parts do not count.
func loudness(a *Audio) float64 {
	var blocks []float64
	for i := 0; i+a.Rate/2 <= a.Frames(); i += a.Rate / 2 {
		var s float64
		for _, v := range a.Data[2*i : 2*(i+a.Rate/2)] {
			s += float64(v) * float64(v)
		}
		blocks = append(blocks, math.Sqrt(s/float64(a.Rate)))
	}
	return quantile(blocks, 0.75)
}
