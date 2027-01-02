package automix

import (
	"math"
	"math/rand/v2"
	"testing"
)

const rate = 44100

// song is a kick on every beat with a bass note under it and noise hats between.
func song(seconds, bpm float64, quietIntro, quietOutro float64) *Audio {
	a := &Audio{rate, make([]float32, int(seconds*rate)*2)}
	noise := rand.New(rand.NewPCG(1, uint64(bpm)))
	period := 60 / bpm
	for i := 0; i < a.Frames(); i++ {
		t := float64(i) / rate
		beat := math.Floor(t / period)
		in := t - beat*period
		kick := math.Exp(-in*30) * math.Sin(2*math.Pi*55*in) * 0.6
		if int(beat)%4 == 0 {
			kick *= 1.5
		}
		hat := math.Exp(-math.Abs(in-period/2)*120) * (noise.Float64()*2 - 1) * 0.2
		// Chords and the click of the kick, so that the song is more than its bass.
		click := math.Exp(-in*200) * (noise.Float64()*2 - 1) * 0.3
		pad := 0.08 * (math.Sin(2*math.Pi*440*t) + math.Sin(2*math.Pi*660*t))
		v := kick + click + hat + pad + 0.1*math.Sin(2*math.Pi*110*t)
		if t < quietIntro || t > seconds-quietOutro {
			v = 0.02 * math.Sin(2*math.Pi*220*t)
		}
		a.Data[2*i], a.Data[2*i+1] = float32(v), float32(v)
	}
	return a
}

func check(t *testing.T, name string, tail, head *Audio, x Transition) {
	t.Helper()
	over := len(x.Mix) / 2
	if x.Cut <= 0 || x.Cut > tail.Frames() || x.Resume <= 0 || x.Resume > head.Frames() || x.Take <= 0 || x.Take >= over {
		t.Fatalf("%s: cut %d resume %d take %d of %d", name, x.Cut, x.Resume, x.Take, over)
	}
	var peak float32
	for _, v := range x.Mix {
		peak = max(peak, abs32(v))
	}
	if peak > 1 {
		t.Errorf("%s: clips at %.2f", name, peak)
	}
	// The mix takes over from the first song and hands over to the second without a jump.
	for i := 0; i < 64; i++ {
		start := math.Abs(float64(x.Mix[2*i] - tail.Data[2*(x.Cut+i)]))
		end := math.Abs(float64(x.Mix[2*(over-64+i)] - head.Data[2*(x.Resume-64+i)]))
		if start > 0.02 || end > 0.02 {
			t.Fatalf("%s: seam off by %.3f and %.3f", name, start, end)
		}
	}
}

func TestMatchingTemposAreMixedOnTheBeat(t *testing.T) {
	tail, head := song(120, 120, 0, 0), song(120, 124, 0, 0)
	x, ok := Auto(tail, head, 200, nil, nil)
	if !ok || x.Kind != "beat" {
		t.Fatal(ok, x.Kind)
	}
	check(t, "beat", tail, head, x)
}

func TestFarTemposChangeBasses(t *testing.T) {
	tail, head := song(120, 92, 0, 0), song(120, 140, 0, 0)
	x, ok := Auto(tail, head, 200, nil, nil)
	if !ok || x.Kind != "bass" {
		t.Fatal(ok, x.Kind)
	}
	check(t, "bass", tail, head, x)
}

// A quiet intro is skipped and a trailing outro is cut.
func TestQuietEndsAreLeftOut(t *testing.T) {
	e := ends(song(120, 120, 0, 20), song(120, 124, 20, 0), 200)
	if math.Abs(e.OutA-100) > 3 || math.Abs(e.FullB-20) > 3 {
		t.Errorf("out %.1f in %.1f", e.OutA, e.FullB)
	}
}

func TestCrossfade(t *testing.T) {
	tail, head := song(60, 120, 0, 0), song(60, 140, 0, 0)
	x, ok := Crossfade(tail, head, 5)
	if !ok || len(x.Mix)/2 != 5*rate {
		t.Fatal(ok, len(x.Mix)/2)
	}
	check(t, "crossfade", tail, head, x)
}

// Two voices do not sing over each other for long: no six seconds of swapping basses.
func TestTwoVoicesGetAShortCrossfade(t *testing.T) {
	tail, head := song(120, 92, 0, 0), song(120, 140, 0, 0)
	voice := Voice{{0, 200}}
	x, ok := Auto(tail, head, 200, voice, voice)
	if !ok || x.Kind != "crossfade" {
		t.Fatal(ok, x.Kind)
	}
	if x, _ := Auto(tail, head, 200, voice, nil); x.Kind != "bass" {
		t.Fatal("one voice alone changes nothing", x.Kind)
	}
}

// The two songs together never come out much quieter than they are on their own.
func TestTransitionsDoNotDip(t *testing.T) {
	for _, bpm := range [][2]float64{{120, 124}, {92, 140}} {
		tail, head := song(120, bpm[0], 0, 0), song(120, bpm[1], 0, 0)
		x, ok := Auto(tail, head, 200, nil, nil)
		if !ok {
			t.Fatal("no transition")
		}
		usual := rms(tail.Data, 40*rate, 60*rate)
		for at := 0; at+rate <= len(x.Mix)/2; at += rate / 2 {
			if got := rms(x.Mix, at, at+rate); got < 0.75*usual {
				t.Errorf("%s at %.1f s: %.3f of %.3f", x.Kind, float64(at)/rate, got, usual)
			}
		}
	}
}

// Loud hats between the beats do not move the beats off the kick.
func TestBeatsStayOnTheKick(t *testing.T) {
	a := song(60, 120, 0, 0)
	noise := rand.New(rand.NewPCG(7, 7))
	for i := 0; i < a.Frames(); i++ {
		in := math.Mod(float64(i)/rate+0.25, 0.5)
		v := float32(math.Exp(-in*90) * (noise.Float64()*2 - 1) * 0.45)
		a.Data[2*i] += v
		a.Data[2*i+1] += v
	}
	g := analyze(a, 0, 60)
	off := 0
	for _, b := range g.Beats {
		if d := math.Mod(b, 0.5); math.Min(d, 0.5-d) > 0.07 {
			off++
		}
	}
	if len(g.Beats) < 100 || off > len(g.Beats)/10 {
		t.Fatalf("%d of %d beats off the kick", off, len(g.Beats))
	}
}

func TestChangingChordsMarkTheBarsAndPhrases(t *testing.T) {
	// Level kicks: only the chords say where bars and phrases start.
	a := &Audio{rate, make([]float32, 64*rate*2)}
	noise := rand.New(rand.NewPCG(3, 3))
	roots := []float64{261.6, 349.2, 392.0, 293.7}
	for i := 0; i < a.Frames(); i++ {
		sec := float64(i) / rate
		beat := int(sec / 0.5)
		in := sec - float64(beat)*0.5
		// One bar of a chord, and another key in every other phrase of 8 bars.
		bar := (beat - 1) / 4
		hz := roots[bar%4] * []float64{1, 1.189}[(bar/8)%2]
		v := math.Exp(-in*30)*math.Sin(2*math.Pi*55*in)*0.6 + math.Exp(-in*200)*(noise.Float64()*2-1)*0.3 +
			0.1*(math.Sin(2*math.Pi*hz*sec)+math.Sin(2*math.Pi*hz*1.5*sec))
		a.Data[2*i], a.Data[2*i+1] = float32(v), float32(v)
	}
	g := extend(analyze(a, 0, 64))
	// Bars begin half a second in, every two seconds.
	at := g.Beats[g.Down]
	if d := math.Mod(at-0.5+2, 2); math.Min(d, 2-d) > 0.1 {
		t.Errorf("bar at %.2f", at)
	}
	phrase := g.Beats[((g.Phrase%32)+32)%32]
	if d := math.Mod(phrase-0.5+16, 16); math.Min(d, 16-d) > 0.1 || g.PhraseSure < sureOfPhrases {
		t.Errorf("phrase at %.2f, sure %.2f", phrase, g.PhraseSure)
	}
}
