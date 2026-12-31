package automix

import "math"

// The parts of the two songs a transition looks at.
const (
	TailSeconds = 120 // of the first song
	HeadSeconds = 120 // of the second
)

// Transition tells the player how to pass from one song into the next.
type Transition struct {
	Kind   string    // "beat", "bass" or "crossfade"
	Cut    int       // frame of the first song's tail where Mix begins
	Mix    []float32 // interleaved stereo
	Resume int       // frame of the second song where it goes on by itself
	Take   int       // frame of Mix from which the second song is the one being heard
}

// Crossfade overlaps the end of tail with the start of head for the given seconds, leaving
// out the silence at both ends.
func Crossfade(tail, head *Audio, seconds float64) (Transition, bool) {
	if !enough(tail, head) || seconds <= 0 {
		return Transition{}, false
	}
	_, end := audible(tail)
	start, _ := audible(head)
	seconds = math.Min(seconds, math.Min(end, length(head)-start)/2)
	return take("crossfade", mixShort(tail, head, end, start, seconds))
}

// Auto picks the transition that suits the two songs: a mix on the beat when both have a
// clear rhythm and close tempos, otherwise a crossfade in which the basses change places.
// headLength is the length of the whole second song, and the voices say where each is
// sung. It returns false when nothing would sound better than leaving the songs as they are.
func Auto(tail, head *Audio, headLength float64, voiceA, voiceB Voice) (Transition, bool) {
	if !enough(tail, head) {
		return Transition{}, false
	}
	e := ends(tail, head, headLength)
	ga := analyze(tail, e.OutA-75, e.OutA+2)
	from := math.Max(0, e.FullB-12)
	gb := analyze(head, from, from+60)
	for _, limits := range []Limits{careful, daring} {
		if p := choose(limits, e, ga, gb, voiceA, voiceB); p.Kind == "beat" {
			if r := mixBeat(tail, head, p); !hole(r) {
				return take("beat", r)
			}
		}
	}
	entry := math.Max(e.StartB, e.FullB)
	// Two voices over six seconds are worse than a short crossfade.
	clash := voiceA.sung(e.OutA-6, e.OutA) > 1.5 && voiceB.sung(entry, entry+6) > 1.5
	if !clash {
		if r := mixBass(tail, head, e.OutA, entry); !hole(r) {
			return take("bass", r)
		}
	}
	if r := mixShort(tail, head, e.OutA, entry, 2); !hole(r) {
		return take("crossfade", r)
	}
	if clash {
		if r := mixBass(tail, head, e.OutA, entry); !hole(r) {
			return take("bass", r)
		}
	}
	return Transition{}, false
}

// Voice is where a song is sung, in seconds of the audio given. It is empty when that is
// not known.
type Voice []Span

// Span is a stretch of singing.
type Span struct{ From, To float64 }

// sung is how many of the seconds [from, to) have a voice.
func (v Voice) sung(from, to float64) float64 {
	var s float64
	for _, p := range v {
		s += math.Max(0, math.Min(to, p.To)-math.Max(from, p.From))
	}
	return math.Min(s, to-from)
}

func length(a *Audio) float64 { return float64(a.Frames()) / float64(a.Rate) }

func enough(a, b *Audio) bool {
	return a.Rate > 0 && a.Rate == b.Rate && length(a) >= 20 && length(b) >= 20
}

func take(kind string, r Result) (Transition, bool) {
	t := Transition{Kind: kind, Cut: r.cut, Resume: r.resume, Take: r.take, Mix: r.Audio.Data[2*r.begin : 2*r.end]}
	return t, t.Cut > 0 && t.Resume > 0 && len(t.Mix) > 0
}
