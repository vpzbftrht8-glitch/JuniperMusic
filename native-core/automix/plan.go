package automix

import (
	"fmt"
	"math"
	"slices"
)

// Plan is the chosen transition. Times are seconds in each song.
type Plan struct {
	Kind      string // "beat" or "fade"
	Beats     int
	OutA, InB int  // beat index where the overlap starts
	A, B      Grid // grids on the same metrical level
	At, Entry float64
	Fade      float64 // seconds of the plain crossfade
	Cut, Skip float64 // seconds left out of the end of A and the start of B
	Why       []string
}

// extend carries the beat grid over quiet starts and ends, keeping the downbeats in place.
func extend(g Grid) Grid {
	if len(g.Beats) == 0 {
		return g
	}
	beats := slices.Clone(g.Beats)
	added := 0
	for beats[0]-g.Period >= g.Start-0.15 {
		beats = slices.Insert(beats, 0, beats[0]-g.Period)
		added++
	}
	for beats[len(beats)-1]+g.Period <= g.End+0.15 {
		beats = append(beats, beats[len(beats)-1]+g.Period)
	}
	g.Beats, g.Down, g.Phrase = beats, (g.Down+added)%4, g.Phrase+added
	return g
}

// level puts B on the same metrical level as A: half and double time count as equal.
func level(a, b Grid) (Grid, string) {
	switch r := b.Period / a.Period; {
	case r < 0.7:
		var beats []float64
		for i := b.Down % 2; i < len(b.Beats); i += 2 {
			beats = append(beats, b.Beats[i])
		}
		b.Down, b.Phrase, b.Beats, b.Period = b.Down/2, b.Phrase/2, beats, b.Period*2
		return b, "drugi utwór liczony co drugie uderzenie"
	case r > 1.45:
		var beats []float64
		for i, t := range b.Beats {
			beats = append(beats, t)
			if i+1 < len(b.Beats) {
				beats = append(beats, (t+b.Beats[i+1])/2)
			}
		}
		b.Down, b.Phrase, b.Beats, b.Period = b.Down*2%4, b.Phrase*2, beats, b.Period/2
		return b, "drugi utwór liczony podwójnie"
	}
	return b, ""
}

const sureOfPhrases = 0.25

// boundary is the first beat from at, going by step, that starts a run of size beats counted
// from the phrase start.
func boundary(g Grid, at, step, size int) (int, bool) {
	for i := at; i >= 0 && i < len(g.Beats) && (i-at)*(i-at) < size*size; i += step {
		if ((i-g.Phrase)%size+size)%size == 0 {
			return i, true
		}
	}
	return 0, false
}

// Ends are the places the transition aims at.
type Ends struct {
	AudibleA, OutA float64 // where A's sound ends, and where it stops going
	StartB, FullB  float64 // where B's sound begins, and where it gets going
}

func ends(a, b *Audio, lengthB float64) Ends {
	_, endA := audible(a)
	startB, _ := audible(b)
	return Ends{endA, fullEnd(a, endA), startB, fullStart(b, startB, lengthB)}
}

// Limits say how sure and how close two songs must be for a beat mix.
type Limits struct{ Sure, Diff, Down float64 }

var (
	careful = Limits{0.75, 0.06, 0.2}
	daring  = Limits{0.55, 0.12, 0} // used now and then by the experiments
)

func choose(l Limits, e Ends, ga, gb Grid, va, vb Voice) Plan {
	p := Plan{Kind: "fade", A: ga, B: gb}
	why := func(f string, args ...any) { p.Why = append(p.Why, fmt.Sprintf(f, args...)) }
	// A plain crossfade: A leaves where it stops going and B arrives where it gets going.
	fade := func(seconds float64) Plan {
		p.Kind, p.Fade, p.Beats = "fade", seconds, 0
		p.At = e.OutA
		p.Entry = math.Max(e.StartB, e.FullB)
		p.Cut, p.Skip = e.AudibleA-p.At, p.Entry-e.StartB
		return p
	}
	if ga.Confidence < l.Sure || len(ga.Beats) < 24 {
		why("pierwszy utwór nie ma na końcu pewnego rytmu (%.0f%%)", ga.Confidence*100)
		return fade(3)
	}
	ga = extend(ga)
	p.A = ga
	if gb.Confidence < l.Sure || len(gb.Beats) < 24 {
		why("drugi utwór nie ma na początku pewnego rytmu (%.0f%%)", gb.Confidence*100)
		return fade(3)
	}
	gb = extend(gb)
	gb, note := level(ga, gb)
	if note != "" {
		why("%s", note)
	}
	p.B = gb
	downbeats := func(g Grid, from int) int { // first downbeat at or after from
		return from + ((g.Down-from)%4+4)%4
	}
	lastDown := func(g Grid, t float64) int {
		i := len(g.Beats) - 1
		for i >= 0 && (g.Beats[i] > t || (i-g.Down)%4 != 0) {
			i--
		}
		return i
	}
	diff := math.Abs(gb.Period/ga.Period - 1)
	if diff > l.Diff {
		why("tempa różnią się o %.0f%%, więc bez miksu na beat", diff*100)
		return fade(3)
	}
	if math.Min(ga.DownSure, gb.DownSure) < l.Down {
		why("nie wiadomo na pewno, gdzie zaczynają się takty")
		return fade(3)
	}
	n := 16
	switch {
	case diff > 0.04:
		n = 8
	case diff < 0.015 && ga.DownSure > 0.4 && gb.DownSure > 0.4:
		n = 32
	}
	first := downbeats(gb, 0)
	for {
		// B enters where something already happens, on the downbeat there.
		jb := first
		for k := first; k < len(gb.Beats); k += 4 {
			if gb.Beats[k] >= e.FullB-gb.Period {
				jb = k
				break
			}
		}
		latest := lastDown(ga, e.OutA+ga.Period*0.5-float64(n)*ga.Period)
		out := latest
		// Leave where a part of the song ends: at the start of an 8 bar phrase when they
		// are clearly heard, otherwise of half of one.
		if ga.DownSure > 0.2 {
			if i, ok := boundary(ga, latest, -4, 32); ok && ga.PhraseSure >= sureOfPhrases {
				out = i
			} else if i, ok := boundary(ga, latest, -4, 16); ok {
				out = i
			}
		}
		// And come in where a part of the next one begins.
		if gb.PhraseSure >= sureOfPhrases && gb.DownSure > 0.2 {
			if i, ok := boundary(gb, jb, 4, 16); ok && gb.Beats[i]-e.StartB <= maxSkip {
				jb = i
			}
		}
		fits := out >= 0 && out+n < len(ga.Beats) && jb+n < len(gb.Beats)
		bothSing := fits && va.sung(ga.Beats[out], ga.Beats[out+n]) > 2 && vb.sung(gb.Beats[jb], gb.Beats[jb+n]) > 2
		if bothSing && n > 8 {
			why("oba utwory śpiewają w tym miejscu, więc przejście jest krótsze")
		} else if fits {
			p.Kind, p.Beats, p.OutA, p.InB = "beat", n, out, jb
			p.Cut = math.Max(0, e.AudibleA-ga.Beats[out+n])
			p.Skip = math.Max(0, gb.Beats[jb]-e.StartB)
			break
		}
		if n <= 8 {
			why("za mało taktów na miks")
			return fade(3)
		}
		n /= 2
	}
	why("tempa: %.1f i %.1f BPM, różnica %.1f%%", 60/ga.Period, 60/gb.Period, diff*100)
	return p
}
