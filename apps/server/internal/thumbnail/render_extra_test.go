package thumbnail

import (
	"image"
	"testing"
)

func TestIsDigit(t *testing.T) {
	for b := byte('0'); b <= '9'; b++ {
		if !isDigit(b) {
			t.Errorf("isDigit(%q) = false, want true", b)
		}
	}
	for _, b := range []byte{'a', 'Z', ' ', '.', '-'} {
		if isDigit(b) {
			t.Errorf("isDigit(%q) = true, want false", b)
		}
	}
}

func TestIsComicImage(t *testing.T) {
	cases := map[string]bool{
		"page1.jpg":  true,
		"page1.JPEG": true,
		"cover.png":  true,
		"a.webp":     true,
		"a.gif":      true,
		"a.bmp":      true,
		"readme.txt": false,
		"page1.tiff": false,
	}
	for name, want := range cases {
		if got := isComicImage(name); got != want {
			t.Errorf("isComicImage(%q) = %v, want %v", name, got, want)
		}
	}
}

func TestNaturalLess_OrdersNumericGroupsNumerically(t *testing.T) {
	if !naturalLess("page2.jpg", "page10.jpg") {
		t.Error("naturalLess(page2.jpg, page10.jpg) = false, want true")
	}
	if naturalLess("page10.jpg", "page2.jpg") {
		t.Error("naturalLess(page10.jpg, page2.jpg) = true, want false")
	}
	if naturalLess("a.jpg", "a.jpg") {
		t.Error("naturalLess(a.jpg, a.jpg) = true, want false (equal)")
	}
	if !naturalLess("a.jpg", "b.jpg") {
		t.Error("naturalLess(a.jpg, b.jpg) = false, want true")
	}
	if !naturalLess("page1.jpg", "page1_extra.jpg") {
		t.Error("naturalLess(page1.jpg, page1_extra.jpg) = false, want true (shorter prefix)")
	}
}

func TestContainThumbnail_PreservesAspectRatio(t *testing.T) {
	src := image.NewRGBA(image.Rect(0, 0, 200, 100))
	dst := Contain(src, 50)
	b := dst.Bounds()
	if b.Dx() != 50 {
		t.Errorf("wide image: Dx() = %d, want 50 (long side)", b.Dx())
	}
	if b.Dy() != 25 {
		t.Errorf("wide image: Dy() = %d, want 25 (aspect-preserved)", b.Dy())
	}

	src = image.NewRGBA(image.Rect(0, 0, 100, 200))
	dst = Contain(src, 50)
	b = dst.Bounds()
	if b.Dy() != 50 {
		t.Errorf("tall image: Dy() = %d, want 50 (long side)", b.Dy())
	}
	if b.Dx() != 25 {
		t.Errorf("tall image: Dx() = %d, want 25 (aspect-preserved)", b.Dx())
	}
}

// External-tool output is bounded: the writer fails the copy once over limit.
func TestCapWriter_RejectsOutputOverLimit(t *testing.T) {
	cw := &capWriter{max: 8}
	if _, err := cw.Write([]byte("12345678")); err != nil {
		t.Fatalf("within limit: %v", err)
	}
	if _, err := cw.Write([]byte("9")); err == nil {
		t.Fatal("write over the limit must fail")
	}
	if cw.Len() != 8 {
		t.Fatalf("buffer grew past the limit: %d", cw.Len())
	}
}
