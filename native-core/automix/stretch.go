package automix

/*
#cgo CXXFLAGS: -std=c++17 -O3 -ffast-math -I${SRCDIR}/../third_party/signalsmith-stretch -I${SRCDIR}/../third_party
#cgo windows LDFLAGS: -lstdc++
#cgo linux LDFLAGS: -lstdc++ -lm
#cgo darwin LDFLAGS: -lc++
#include "stretch.h"
*/
import "C"
import (
	"math"
	"unsafe"
)

const mapBlock = 256

// render plays src along the time map at(t) = source frame for output frame t. Where the
// map runs at normal speed for the whole stretch, the samples are copied untouched.
func render(src *Audio, at func(t float64) float64, frames int) []float32 {
	out := make([]float32, frames*2)
	native := true
	start := at(0)
	for t := 0; t <= frames; t += mapBlock {
		if math.Abs(at(float64(t))-start-float64(t)) > float64(src.Rate)*0.004 {
			native = false
			break
		}
	}
	if native {
		from := int(math.Round(start))
		for i := 0; i < frames; i++ {
			if j := from + i; j >= 0 && j < src.Frames() {
				out[2*i], out[2*i+1] = src.Data[2*j], src.Data[2*j+1]
			}
		}
		return out
	}
	points := frames/mapBlock + 3
	m := make([]float64, points)
	for k := range m {
		m[k] = at(float64(k * mapBlock))
	}
	C.stretch_map((*C.float)(unsafe.Pointer(&src.Data[0])), C.int(src.Frames()),
		(*C.double)(unsafe.Pointer(&m[0])), C.int(points), mapBlock,
		(*C.float)(unsafe.Pointer(&out[0])), C.int(frames), C.float(src.Rate))
	return out
}
