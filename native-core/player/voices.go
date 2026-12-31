package player

import (
	"context"
	"time"

	"github.com/InkCitrus/apple-music-native-core/automix"
)

// singing is where a song is sung, as pairs of milliseconds from the app's timed lyrics.
type singing [][2]int64

// How long a preparation waits for the app to say where the two songs are sung.
var voiceWait = 8 * time.Second

func (s singing) voice(start float64) automix.Voice {
	var v automix.Voice
	for _, span := range s {
		v = append(v, automix.Span{From: float64(span[0])/1000 - start, To: float64(span[1])/1000 - start})
	}
	return v
}

// SetVocals records where a song is sung. An empty list says its lyrics do not tell.
func (p *Player) SetVocals(id string, spans [][2]int64) {
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.vocals == nil || len(p.vocals) >= 64 {
		p.vocals = map[string]singing{}
	}
	p.vocals[id] = spans
	if p.vocalsSet != nil {
		close(p.vocalsSet)
		p.vocalsSet = nil
	}
}

// waitVoices returns what is known of the two songs, waiting a while for the lyrics.
func (p *Player) waitVoices(ctx context.Context, first, second string) [2]singing {
	deadline := time.After(voiceWait)
	for late := false; ; {
		p.mu.Lock()
		a, knowA := p.vocals[first]
		b, knowB := p.vocals[second]
		if knowA && knowB || late {
			p.mu.Unlock()
			return [2]singing{a, b}
		}
		if p.vocalsSet == nil {
			p.vocalsSet = make(chan struct{})
		}
		set := p.vocalsSet
		p.mu.Unlock()
		select {
		case <-set:
		case <-deadline:
			late = true
		case <-ctx.Done():
			late = true
		}
	}
}
